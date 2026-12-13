<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type {
    GateDecisionPayload,
    GateForm,
    GatePayload,
    WorkflowRun,
    WorkflowStepRun
  } from '$lib/types/cockpit';
  import Icon from './Icon.svelte';

  let {
    run,
    gate
  }: {
    run: WorkflowRun;
    gate: WorkflowStepRun;
  } = $props();

  let revising = $state(false);
  let note = $state('');
  let showFullCheckOutput = $state(false);
  let noteInputEl = $state<HTMLTextAreaElement | null>(null);

  // Structured gate form state (reset whenever gate id/revision/payload changes)
  let selectedChoice = $state('');
  let draftTexts = $state<Record<string, string>>({});
  let triageChoices = $state<Record<string, string>>({});
  let triageNotes = $state<Record<string, string>>({});
  let openTriageNoteIds = $state<Record<string, boolean>>({});
  let imageBlobUrls = $state<Record<string, string>>({});

  let busy = $derived(cockpit.pendingRunActions.has(run.id));

  let gateForm = $derived<GateForm>(
    gate.gate_form === 'pick_one' ||
      gate.gate_form === 'edit_text' ||
      gate.gate_form === 'triage_list'
      ? gate.gate_form
      : 'approve'
  );

  let retry = $derived(gate.is_escalation && gateForm === 'approve');
  let gateFormLabel = $derived.by(() => {
    if (retry) return 'REVIEW';
    switch (gateForm) {
      case 'pick_one':
        return 'PICK ONE';
      case 'edit_text':
        return 'EDIT TEXT';
      case 'triage_list':
        return 'TRIAGE LIST';
      default:
        return 'APPROVE';
    }
  });

  let gatePayload = $derived.by<GatePayload>(() => {
    if (!gate.gate_payload_json) return {};
    try {
      const parsed = JSON.parse(gate.gate_payload_json) as GatePayload;
      return parsed && typeof parsed === 'object' ? parsed : {};
    } catch {
      return {};
    }
  });

  let totalSteps = $derived.by(() => {
    try {
      const parsed = JSON.parse(run.definition_json) as { steps?: unknown[] };
      return parsed.steps?.length ?? 0;
    } catch {
      return 0;
    }
  });

  let gateSummary = $derived.by(() => {
    const payloadSummary = gatePayload.summary?.trim();
    if (payloadSummary) return payloadSummary;
    if (gate.is_escalation) {
      return 'STEP FAILED — REVIEW OUTPUT';
    }
    try {
      const parsed = JSON.parse(run.definition_json) as {
        steps?: Array<{ id?: string; description?: string }>;
      };
      return parsed.steps?.find((s) => s.id === gate.step_id)?.description ?? 'APPROVAL REQUIRED';
    } catch {
      return 'APPROVAL REQUIRED';
    }
  });

  let latestCheckStep = $derived.by(() => {
    if (gate.is_escalation) return gate;
    for (let i = run.steps.length - 1; i >= 0; i--) {
      const s = run.steps[i];
      if (s.step_kind === 'check' && (s.status === 'completed' || s.status === 'failed')) {
        return s;
      }
    }
    return null;
  });

  let pickOptions = $derived(gatePayload.options ?? []);
  let editDrafts = $derived(gatePayload.drafts ?? []);
  let triageChoicesList = $derived(gatePayload.choices ?? []);
  let triageItems = $derived(gatePayload.items ?? []);
  let gateLinks = $derived((gatePayload.links ?? []).filter((l) => isSafeExternalUrl(l.url)));
  let gateImages = $derived(gatePayload.images ?? []);
  let allGateImages = $derived.by(() => {
    const combined = [...gateImages];
    for (const item of triageItems) {
      if (item.images?.length) {
        combined.push(...item.images);
      }
    }
    return combined;
  });

  function imageKey(img: { path: string; url?: string | null }): string {
    return img.url?.trim() || img.path;
  }

  let triageChoiceCounts = $derived.by(() => {
    const counts: Record<string, number> = {};
    for (const choice of triageChoicesList) {
      counts[choice] = 0;
    }
    for (const item of triageItems) {
      const chosen = triageChoices[item.id];
      if (chosen && chosen in counts) {
        counts[chosen] += 1;
      }
    }
    return counts;
  });

  let resolvedTriageCount = $derived.by(() => {
    let count = 0;
    for (const item of triageItems) {
      const chosen = triageChoices[item.id];
      if (chosen && triageChoicesList.includes(chosen)) {
        count += 1;
      }
    }
    return count;
  });

  let canApprove = $derived.by(() => {
    if (busy) return false;
    switch (gateForm) {
      case 'pick_one':
        return (
          selectedChoice !== '' && pickOptions.some((opt) => opt.id === selectedChoice)
        );
      case 'edit_text':
        return editDrafts.every((d) => typeof draftTexts[d.id] === 'string');
      case 'triage_list':
        return (
          triageChoicesList.length > 0 &&
          triageItems.every((item) => triageChoicesList.includes(triageChoices[item.id] ?? ''))
        );
      default:
        return true;
    }
  });

  let primaryActionLabel = $derived.by(() => {
    if (gate.is_escalation && gateForm === 'approve') return 'OVERRIDE';
    switch (gateForm) {
      case 'pick_one':
        return 'SUBMIT CHOICE';
      case 'edit_text':
        return 'APPROVE DRAFTS';
      case 'triage_list':
        if (gate.is_escalation) return triageChoiceCounts.fix ? 'FIX SELECTED' : 'IGNORE AND CONTINUE';
        return 'SUBMIT TRIAGE';
      default:
        return 'APPROVE';
    }
  });

  let lastGateKey = '';
  $effect(() => {
    const key = `${gate.id}:${gate.gate_revision ?? 1}:${gate.gate_payload_json ?? ''}`;
    if (key === lastGateKey) return;
    lastGateKey = key;

    revising = false;
    note = '';

    const payload = gatePayload;
    if (gateForm === 'pick_one') {
      const opts = payload.options ?? [];
      selectedChoice =
        payload.default && opts.some((o) => o.id === payload.default)
          ? payload.default
          : (opts[0]?.id ?? '');
    } else {
      selectedChoice = '';
    }

    if (gateForm === 'edit_text') {
      const nextDrafts: Record<string, string> = {};
      for (const d of payload.drafts ?? []) {
        nextDrafts[d.id] = d.text;
      }
      draftTexts = nextDrafts;
    } else {
      draftTexts = {};
    }

    if (gateForm === 'triage_list') {
      const allowed = payload.choices ?? [];
      const nextChoices: Record<string, string> = {};
      for (const item of payload.items ?? []) {
        nextChoices[item.id] =
          item.default && allowed.includes(item.default)
            ? item.default
            : (allowed[0] ?? '');
      }
      triageChoices = nextChoices;
      triageNotes = {};
      openTriageNoteIds = {};
    } else {
      triageChoices = {};
      triageNotes = {};
      openTriageNoteIds = {};
    }
  });

  $effect(() => {
    const images = allGateImages;
    if (images.length === 0) {
      imageBlobUrls = {};
      return;
    }

    let cancelled = false;
    const createdBlobUrls: string[] = [];

    void (async () => {
      const next: Record<string, string> = {};
      for (const img of images) {
        const key = imageKey(img);
        if (key in next) continue;
        const src = img.url?.trim() ?? '';
        if (!src) continue;
        if (src.startsWith('/')) {
          const blobUrl = await transport.fetchArtifactBlobUrl(src);
          if (cancelled) {
            if (blobUrl) URL.revokeObjectURL(blobUrl);
            return;
          }
          if (blobUrl) {
            createdBlobUrls.push(blobUrl);
            next[key] = blobUrl;
          }
        } else if (isSafeExternalUrl(src)) {
          next[key] = src;
        }
      }
      if (!cancelled) {
        imageBlobUrls = next;
      }
    })();

    return () => {
      cancelled = true;
      for (const url of createdBlobUrls) {
        URL.revokeObjectURL(url);
      }
    };
  });

  function isSafeExternalUrl(raw?: string | null): boolean {
    if (!raw) return false;
    const trimmed = raw.trim();
    return trimmed.startsWith('https://') || trimmed.startsWith('http://');
  }

  function countLines(text: string): number {
    if (!text) return 1;
    return text.split('\n').length;
  }

  function toggleTriageNote(itemId: string) {
    openTriageNoteIds = {
      ...openTriageNoteIds,
      [itemId]: !openTriageNoteIds[itemId]
    };
  }

  function beginRevise() {
    if (!gate.revise_to_step_id) return;
    revising = true;
    queueMicrotask(() => noteInputEl?.focus());
  }

  function handleApprove() {
    if (!canApprove) return;
    const payload: GateDecisionPayload = {
      action: 'approve',
      note: note.trim() ? note.trim() : null
    };

    if (gateForm === 'pick_one') {
      payload.choice = selectedChoice;
    } else if (gateForm === 'edit_text') {
      payload.drafts = editDrafts.map((d) => ({
        id: d.id,
        text: draftTexts[d.id] ?? d.text
      }));
    } else if (gateForm === 'triage_list') {
      payload.items = triageItems.map((item) => {
        const itemNote = triageNotes[item.id]?.trim();
        return {
          id: item.id,
          choice: triageChoices[item.id] ?? '',
          ...(itemNote ? { note: itemNote } : {})
        };
      });
    }

    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, payload);
  }

  function handleSubmitRevise() {
    if (busy || !gate.revise_to_step_id || !note.trim()) return;
    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, {
      action: 'revise',
      note: note.trim()
    });
  }

  function handleAbort() {
    if (busy) return;
    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, {
      action: 'abort',
      note: note.trim() ? note.trim() : null
    });
  }

  function handleCardKeydown(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      if (revising) {
        handleSubmitRevise();
      } else {
        handleApprove();
      }
    } else if (e.key === 'Escape' && revising) {
      e.stopPropagation();
      revising = false;
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<article
  class="my-4 rounded-[var(--radius-panel)] border border-l-[3px] bg-[var(--bg-surface)] {gate.is_escalation
    ? 'border-[var(--accent-red-border)] border-l-[var(--accent-red)]'
    : 'border-[var(--accent-amber-border)] border-l-[var(--accent-amber)]'}"
  aria-label="Decision gate: {gate.step_title}"
  onkeydown={handleCardKeydown}
>
  <!-- Alert figure-plate header band -->
  <div
    class="flex flex-wrap items-center justify-between gap-2 border-b px-4 py-2 {gate.is_escalation
      ? 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)]'
      : 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)]'}"
  >
    <div class="flex flex-wrap items-center gap-2">
      <Icon
        name={gate.is_escalation ? 'alert' : 'shield'}
        size={13}
        class={gate.is_escalation ? 'text-[var(--accent-red)]' : 'text-[var(--accent-amber-badge)]'}
      />
      <span
        class="mc-label {gate.is_escalation
          ? 'text-[var(--accent-red)]'
          : 'text-[var(--accent-amber-badge)]'}"
      >
        {gate.is_escalation ? 'ESCALATION GATE' : 'HOLD GATE'}
      </span>
      <span class="mc-mono text-[11px] text-[var(--text-muted)]">·</span>
      <h3 class="nasa-title text-[13.5px] text-[var(--text-primary)]">
        {gate.step_title}
      </h3>
    </div>

    <div class="flex flex-wrap items-center gap-2">
      <span
        class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)]"
      >
        {gateFormLabel}
      </span>
      {#if totalSteps > 0}
        <span class="mc-mono text-[11px] uppercase tracking-[0.04em] text-[var(--text-secondary)]">
          {run.workflow_title} · STEP {gate.step_idx + 1}/{totalSteps}
        </span>
      {/if}
    </div>
  </div>

  <div class="space-y-3 p-4">
    <p class="mc-mono whitespace-pre-wrap text-[11.5px] leading-relaxed text-[var(--text-secondary)]">
      {gateSummary}
    </p>

    {#if gate.is_escalation && gateForm === 'triage_list' && triageChoiceCounts.fix}
      <p class="text-xs text-[var(--text-secondary)]">
        Fix selected restarts at <code>{gate.revise_to_step_id}</code> and runs the review again.
      </p>
    {/if}

    <!-- External links (approve, triage_list, etc.) -->
    {#if gateLinks.length > 0}
      <div class="flex flex-wrap items-center gap-1.5">
        {#each gateLinks as link, idx (`${link.url}:${idx}`)}
          <a
            href={link.url}
            target="_blank"
            rel="noopener noreferrer"
            class="mc-mono inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2 py-1 text-[10.5px] font-medium text-[var(--accent-paper)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper-border)] hover:bg-[var(--accent-paper-soft)]"
          >
            <span>{link.label}</span>
            <span aria-hidden="true">↗</span>
          </a>
        {/each}
      </div>
    {/if}

    <!-- Inline images (approve and triage_list) -->
    {#if (gateForm === 'approve' || gateForm === 'triage_list') && gateImages.length > 0}
      <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        {#each gateImages as img, idx (`${imageKey(img)}:${idx}`)}
          {@const resolvedSrc = imageBlobUrls[imageKey(img)]}
          <figure class="overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-code)]">
            {#if resolvedSrc}
              <img
                src={resolvedSrc}
                alt={img.caption ?? img.path}
                class="max-h-[240px] w-full bg-[var(--bg-canvas)] object-contain"
              />
            {:else}
              <div
                class="mc-mono flex h-[120px] items-center justify-center gap-1.5 text-[11px] text-[var(--text-muted)]"
              >
                <Icon name="image" size={14} />
                <span>{img.path}</span>
              </div>
            {/if}
            <figcaption
              class="mc-mono flex items-center justify-between gap-2 border-t border-[var(--line)] bg-[var(--bg-code-header)] px-2.5 py-1 text-[10.5px] text-[var(--text-secondary)]"
            >
              <span class="truncate">{img.caption ?? img.path}</span>
              {#if img.caption}
                <span class="shrink-0 text-[10px] text-[var(--text-muted)]">{img.path}</span>
              {/if}
            </figcaption>
          </figure>
        {/each}
      </div>
    {/if}

    <!-- Form 2: pick_one -->
    {#if gateForm === 'pick_one'}
      {#if pickOptions.length === 0}
        <div
          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-2 text-[11px] text-[var(--accent-red)]"
        >
          NO OPTIONS AVAILABLE IN GATE PAYLOAD
        </div>
      {:else}
        <div class="space-y-1.5" role="radiogroup" aria-label={gate.step_title}>
          {#each pickOptions as opt (opt.id)}
            {@const checked = selectedChoice === opt.id}
            <label
              class="flex cursor-pointer items-start gap-2.5 rounded-[var(--radius-ctrl)] border px-3 py-2 transition-colors duration-100 ease-out {checked
                ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)]'
                : 'border-[var(--line)] bg-[var(--bg-elevated)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]'}"
            >
              <input
                type="radio"
                name="gate-pick-{gate.id}"
                value={opt.id}
                checked={checked}
                disabled={busy}
                onchange={() => (selectedChoice = opt.id)}
                class="mt-0.5 accent-[var(--accent-paper)]"
              />
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0 text-[10px] font-semibold text-[var(--text-secondary)]"
                  >
                    {opt.id}
                  </span>
                  <span class="text-xs font-semibold text-[var(--text-primary)]">
                    {opt.label}
                  </span>
                </div>
                {#if opt.description}
                  <p class="mt-1 text-[11.5px] leading-snug text-[var(--text-secondary)]">
                    {opt.description}
                  </p>
                {/if}
              </div>
            </label>
          {/each}
        </div>
      {/if}
    {/if}

    <!-- Form 3: edit_text -->
    {#if gateForm === 'edit_text'}
      {#if editDrafts.length === 0}
        <div
          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-2 text-[11px] text-[var(--accent-red)]"
        >
          NO DRAFTS AVAILABLE IN GATE PAYLOAD
        </div>
      {:else}
        <div class="space-y-2.5">
          {#each editDrafts as draft (draft.id)}
            {@const currentText = draftTexts[draft.id] ?? draft.text}
            {@const modified = currentText !== draft.text}
            {@const lines = countLines(currentText)}
            <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-code)]">
              <div
                class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-3 py-1.5"
              >
                <div class="flex min-w-0 flex-wrap items-center gap-2">
                  <label
                    for="gate-draft-{gate.id}-{draft.id}"
                    class="mc-mono text-[11px] font-semibold text-[var(--text-primary)]"
                  >
                    {draft.title ?? draft.id}
                  </label>
                  {#if draft.title && draft.title !== draft.id}
                    <span
                      class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0 text-[10px] text-[var(--text-muted)]"
                    >
                      {draft.id}
                    </span>
                  {/if}
                  {#if modified}
                    <span
                      class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0 text-[9.5px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-amber-badge)]"
                    >
                      MODIFIED
                    </span>
                  {/if}
                </div>

                <div class="flex items-center gap-2.5">
                  <span class="mc-mono text-[10px] text-[var(--text-muted)]">
                    {lines}L · {currentText.length}C
                  </span>
                  {#if isSafeExternalUrl(draft.link)}
                    <a
                      href={draft.link}
                      target="_blank"
                      rel="noopener noreferrer"
                      class="mc-mono text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-paper)] hover:underline"
                    >
                      LINK ↗
                    </a>
                  {/if}
                </div>
              </div>

              <textarea
                id="gate-draft-{gate.id}-{draft.id}"
                value={currentText}
                disabled={busy}
                rows={Math.min(14, Math.max(4, lines + 1))}
                oninput={(e) => {
                  draftTexts = {
                    ...draftTexts,
                    [draft.id]: e.currentTarget.value
                  };
                }}
                class="mc-mono block w-full resize-y bg-[var(--bg-input)] px-3 py-2 text-[11.5px] leading-relaxed text-[var(--text-primary)] outline-none focus:bg-[var(--bg-canvas)]"
              ></textarea>
            </div>
          {/each}
        </div>
      {/if}
    {/if}

    <!-- Form 4: triage_list -->
    {#if gateForm === 'triage_list'}
      <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-elevated)]">
        <!-- Triage telemetry strip -->
        <div
          class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-3 py-1.5"
        >
          <span
            class="mc-mono text-[10.5px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)]"
          >
            {triageItems.length} {triageItems.length === 1 ? 'ITEM' : 'ITEMS'}
          </span>
          <div class="flex flex-wrap items-center gap-2">
            {#each triageChoicesList as choice (choice)}
              <span
                class="mc-mono text-[10.5px] uppercase tracking-[0.05em] text-[var(--text-muted)]"
              >
                {triageChoiceCounts[choice] ?? 0} {choice}
              </span>
            {/each}
          </div>
        </div>

        {#if triageItems.length === 0}
          <div class="mc-mono px-3 py-2.5 text-[11px] text-[var(--text-muted)]">
            0 ITEMS
          </div>
        {:else}
          <div class="divide-y divide-[var(--line)]">
            {#each triageItems as item (item.id)}
              {@const chosen = triageChoices[item.id] ?? ''}
              {@const noteOpen = Boolean(openTriageNoteIds[item.id] || triageNotes[item.id])}
              <div class="space-y-2 px-3 py-2.5">
                <div class="flex flex-wrap items-start justify-between gap-2">
                  <div class="min-w-0 flex-1 space-y-1">
                    <div class="flex flex-wrap items-center gap-2">
                      <span
                        class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0 text-[10px] font-semibold text-[var(--text-muted)]"
                      >
                        {item.id}
                      </span>
                      <span class="text-xs font-semibold text-[var(--text-primary)]">
                        {item.title}
                      </span>
                      {#if isSafeExternalUrl(item.link)}
                        <a
                          href={item.link}
                          target="_blank"
                          rel="noopener noreferrer"
                          class="mc-mono text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-paper)] hover:underline"
                        >
                          LINK ↗
                        </a>
                      {/if}
                    </div>
                    {#if item.body}
                      <p
                        class="mc-mono whitespace-pre-wrap text-[11px] leading-snug text-[var(--text-secondary)]"
                      >
                        {item.body}
                      </p>
                    {/if}
                    {#if item.images && item.images.length > 0}
                      <div class="grid grid-cols-1 gap-2 pt-1 sm:grid-cols-2">
                        {#each item.images as img, idx (`${item.id}:${imageKey(img)}:${idx}`)}
                          {@const resolvedSrc = imageBlobUrls[imageKey(img)]}
                          <figure
                            class="overflow-hidden rounded-[var(--radius-panel)] border border-[var(--line)] bg-[var(--bg-code)]"
                          >
                            {#if resolvedSrc}
                              <img
                                src={resolvedSrc}
                                alt={img.caption ?? img.path}
                                class="max-h-[180px] w-full bg-[var(--bg-canvas)] object-contain"
                              />
                            {:else}
                              <div
                                class="mc-mono flex h-[96px] items-center justify-center gap-1.5 text-[10.5px] text-[var(--text-muted)]"
                              >
                                <Icon name="image" size={13} />
                                <span>{img.path}</span>
                              </div>
                            {/if}
                            <figcaption
                              class="mc-mono flex items-center justify-between gap-2 border-t border-[var(--line)] bg-[var(--bg-code-header)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)]"
                            >
                              <span class="truncate">{img.caption ?? img.path}</span>
                            </figcaption>
                          </figure>
                        {/each}
                      </div>
                    {/if}
                  </div>

                  <div class="flex shrink-0 flex-wrap items-center gap-1">
                    <div
                      class="inline-flex overflow-hidden rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)]"
                      role="group"
                      aria-label="Triage choice for {item.title}"
                    >
                      {#each triageChoicesList as choice, cIdx (choice)}
                        {@const active = chosen === choice}
                        <button
                          type="button"
                          disabled={busy}
                          aria-pressed={active}
                          class="mc-mono px-2 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] transition-colors duration-100 ease-out {cIdx > 0
                            ? 'border-l border-[var(--line)]'
                            : ''} {active
                            ? 'bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                            : 'text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
                          onclick={() => {
                            triageChoices = {
                              ...triageChoices,
                              [item.id]: choice
                            };
                          }}
                        >
                          {choice}
                        </button>
                      {/each}
                    </div>

                    <button
                      type="button"
                      disabled={busy}
                      class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] transition-colors duration-100 ease-out {noteOpen
                        ? 'border-[var(--border-strong)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                        : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'}"
                      onclick={() => toggleTriageNote(item.id)}
                      aria-label="Toggle note for {item.title}"
                    >
                      NOTE
                    </button>
                  </div>
                </div>

                {#if noteOpen}
                  <input
                    type="text"
                    value={triageNotes[item.id] ?? ''}
                    disabled={busy}
                    placeholder="ITEM NOTE…"
                    aria-label="Note for {item.title}"
                    oninput={(e) => {
                      triageNotes = {
                        ...triageNotes,
                        [item.id]: e.currentTarget.value
                      };
                    }}
                    class="w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2.5 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:font-mono placeholder:text-[10.5px] placeholder:text-[var(--text-muted)]"
                  />
                {/if}
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}

    <!-- Latest check / escalation command output -->
    {#if latestCheckStep && (latestCheckStep.check_command || latestCheckStep.check_output)}
      <div
        class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-code)]"
      >
        <div
          class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-3 py-1.5"
        >
          <div class="flex min-w-0 items-center gap-2">
            <Icon
              name={latestCheckStep.check_exit_code === 0 ? 'check' : 'terminal'}
              size={12}
              class={latestCheckStep.check_exit_code === 0
                ? 'text-[var(--accent-green)]'
                : 'text-[var(--accent-red)]'}
            />
            <span class="mc-mono text-[11.5px] text-[var(--text-primary)]">
              {latestCheckStep.check_command || 'Step output'}
            </span>
            {#if latestCheckStep.check_command || latestCheckStep.check_exit_code != null}
              <span
                class="mc-mono shrink-0 whitespace-nowrap rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[10px] font-semibold uppercase {latestCheckStep.check_exit_code === 0
                  ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                  : 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
              >
                EXIT {latestCheckStep.check_exit_code ?? 'TIMEOUT'}
              </span>
            {/if}
          </div>

          {#if latestCheckStep.check_output}
            <button
              type="button"
              class="mc-label text-[10px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
              onclick={() => (showFullCheckOutput = !showFullCheckOutput)}
            >
              {showFullCheckOutput ? 'COLLAPSE' : 'EXPAND'}
            </button>
          {/if}
        </div>

        {#if latestCheckStep.check_output && (gate.is_escalation || showFullCheckOutput)}
          <pre
            class="mc-mono overflow-x-auto p-3 text-[11.5px] leading-relaxed text-[var(--text-secondary)] {showFullCheckOutput
              ? 'max-h-[340px]'
              : 'max-h-[140px]'} overflow-y-auto">{latestCheckStep.check_output}</pre>
        {/if}
      </div>
    {/if}

    {#if retry && !revising}
      <p class="text-xs leading-relaxed text-[var(--text-secondary)]">
        {#if gate.revise_to_step_id}Retry restarts at <code>{gate.revise_to_step_id}</code>.{/if}
        Override continues past this failure.
      </p>
    {/if}

    <!-- Action bar / Revise composer -->
    {#if revising}
      <div class="space-y-2 border-t border-[var(--line)] pt-3">
        <label
          for="gate-revise-note-{gate.id}"
          class="mc-label block text-[var(--text-secondary)]"
        >
          {retry ? 'RETRY' : 'REVISION'}{gate.revise_to_step_id ? ` → ${gate.revise_to_step_id}` : ''}
        </label>
        <textarea
          id="gate-revise-note-{gate.id}"
          bind:this={noteInputEl}
          bind:value={note}
          rows="3"
          placeholder={retry ? 'Why retry this step?' : 'REVISION NOTE…'}
          class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-input)] px-3 py-2 text-xs leading-relaxed text-[var(--text-primary)] outline-none placeholder:font-mono placeholder:text-[11px] placeholder:text-[var(--text-muted)]"
        ></textarea>
        <div class="flex items-center justify-end gap-2">
          <button
            type="button"
            class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10.5px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            disabled={busy}
            onclick={() => (revising = false)}
          >
            BACK
          </button>
          <button
            type="button"
            class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3.5 py-1.5 text-[10.5px] text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-45"
            disabled={busy || !note.trim()}
            onclick={handleSubmitRevise}
          >
            <Icon name="refresh" size={11} />
            <span>{retry ? 'RETRY' : 'REVISE'}{gate.revise_to_step_id ? ` (${gate.revise_to_step_id})` : ''}</span>
          </button>
        </div>
      </div>
    {:else}
      <div
        class="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--line)] pt-3"
      >
        <div class="mc-mono text-[10.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
          {#if gateForm === 'pick_one' && selectedChoice}
            SELECTED: {selectedChoice}
          {:else if gateForm === 'edit_text'}
            {editDrafts.length} {editDrafts.length === 1 ? 'DRAFT' : 'DRAFTS'}
          {:else if gateForm === 'triage_list'}
            {resolvedTriageCount}/{triageItems.length} TRIAGED
          {/if}
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10.5px] text-[var(--accent-red)] transition-colors duration-100 ease-out hover:bg-[var(--accent-red-soft)] disabled:opacity-45"
            disabled={busy}
            onclick={handleAbort}
          >
            <Icon name="x" size={12} />
            <span>ABORT</span>
          </button>

          {#if gate.revise_to_step_id}
            <button
              type="button"
              class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10.5px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
              disabled={busy}
              onclick={beginRevise}
            >
              <Icon name={retry ? 'refresh' : 'edit'} size={11} />
              <span>{retry ? 'RETRY' : 'REVISE'}</span>
            </button>
          {/if}

          <button
            type="button"
            class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-success-bg)] px-3.5 py-1.5 text-[10.5px] text-[var(--btn-success-text)] transition-opacity duration-100 ease-out hover:opacity-90 disabled:opacity-45"
            disabled={!canApprove}
            onclick={handleApprove}
          >
            <Icon name="check" size={12} />
            <span>{primaryActionLabel}</span>
          </button>
        </div>
      </div>
    {/if}
  </div>
</article>
