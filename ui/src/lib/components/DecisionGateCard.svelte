<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { WorkflowRun, WorkflowStepRun } from '$lib/types/cockpit';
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

  let busy = $derived(cockpit.submittingGateRunId === run.id);

  let totalSteps = $derived.by(() => {
    try {
      const parsed = JSON.parse(run.definition_json) as { steps?: unknown[] };
      return parsed.steps?.length ?? 0;
    } catch {
      return 0;
    }
  });

  let gateDescription = $derived.by(() => {
    if (gate.is_escalation) {
      return 'CHECK FAILED AFTER RETRY — REVIEW OUTPUT';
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

  function beginRevise() {
    revising = true;
    queueMicrotask(() => noteInputEl?.focus());
  }

  function handleApprove() {
    if (busy) return;
    void cockpit.decideWorkflowGate(run.id, {
      action: 'approve',
      note: note.trim() ? note.trim() : null
    });
  }

  function handleSubmitRevise() {
    if (busy || !note.trim()) return;
    void cockpit.decideWorkflowGate(run.id, {
      action: 'revise',
      note: note.trim()
    });
  }

  function handleAbort() {
    if (busy) return;
    void cockpit.decideWorkflowGate(run.id, {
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
        FIG. G{gate.step_idx + 1} — {gate.is_escalation ? 'ESCALATION GATE' : 'HOLD GATE'}
      </span>
      <span class="mc-mono text-[11px] text-[var(--text-muted)]">·</span>
      <h3 class="nasa-title text-[13.5px] text-[var(--text-primary)]">
        {gate.step_title}
      </h3>
    </div>

    <span class="mc-mono text-[10px] uppercase tracking-[0.06em] text-[var(--text-secondary)]">
      {#if totalSteps > 0}
        {run.workflow_title} · STEP {gate.step_idx + 1}/{totalSteps} ·
      {/if}
      CKPT-001/G{gate.step_idx + 1}
    </span>
  </div>

  <div class="p-4">
    <p class="mc-mono text-[11.5px] text-[var(--text-secondary)]">
      {gateDescription}
    </p>

    {#if latestCheckStep && latestCheckStep.check_command}
      <div
        class="mt-3 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-code)]"
      >
        <div
          class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-3 py-1.5"
        >
          <div class="flex items-center gap-2">
            <Icon
              name={latestCheckStep.check_exit_code === 0 ? 'check' : 'terminal'}
              size={12}
              class={latestCheckStep.check_exit_code === 0
                ? 'text-[var(--accent-green)]'
                : 'text-[var(--accent-red)]'}
            />
            <span class="mc-mono text-[11.5px] text-[var(--text-primary)]">
              {latestCheckStep.check_command}
            </span>
            <span
              class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[10px] font-semibold uppercase {latestCheckStep.check_exit_code ===
              0
                ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                : 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
            >
              EXIT {latestCheckStep.check_exit_code ?? 'TIMEOUT'}
            </span>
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

    {#if revising}
      <div class="mt-3 space-y-2 border-t border-[var(--line)] pt-3">
        <label
          for="gate-revise-note-{gate.id}"
          class="mc-label block text-[var(--text-secondary)]"
        >
          REVISION{gate.revise_to_step_id ? ` → ${gate.revise_to_step_id}` : ''}
        </label>
        <textarea
          id="gate-revise-note-{gate.id}"
          bind:this={noteInputEl}
          bind:value={note}
          rows="3"
          placeholder="REVISION NOTE…"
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
            <span>REVISE{gate.revise_to_step_id ? ` (${gate.revise_to_step_id})` : ''}</span>
          </button>
        </div>
      </div>
    {:else}
      <div class="mt-3.5 flex flex-wrap items-center justify-end gap-2 border-t border-[var(--line)] pt-3">
        <button
          type="button"
          class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10.5px] text-[var(--accent-red)] transition-colors duration-100 ease-out hover:bg-[var(--accent-red-soft)] disabled:opacity-45"
          disabled={busy}
          onclick={handleAbort}
        >
          <Icon name="x" size={12} />
          <span>ABORT</span>
        </button>

        <button
          type="button"
          class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10.5px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
          disabled={busy}
          onclick={beginRevise}
        >
          <Icon name="edit" size={11} />
          <span>REVISE</span>
        </button>

        <button
          type="button"
          class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-success-bg)] px-3.5 py-1.5 text-[10.5px] text-[var(--btn-success-text)] transition-opacity duration-100 ease-out hover:opacity-90 disabled:opacity-45"
          disabled={busy}
          onclick={handleApprove}
        >
          <Icon name="check" size={12} />
          <span>{gate.is_escalation ? 'OVERRIDE' : 'APPROVE'}</span>
        </button>
      </div>
    {/if}
  </div>
</article>
