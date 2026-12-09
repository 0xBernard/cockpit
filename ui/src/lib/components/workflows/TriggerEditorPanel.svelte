<script lang="ts">
  import CornerTicks from '$lib/components/CornerTicks.svelte';
  import FigurePlate from '$lib/components/FigurePlate.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type {
    TriggerDef,
    TriggerDetail,
    TriggerSummary,
    TriggerTickOutcome
  } from '$lib/types/cockpit';
  import { formatRelativeTime } from '$lib/utils/format';

  let {
    detail,
    summary = null,
    isNew = false,
    onSaved,
    onDeleted,
    onJumpToWorkflow
  }: {
    detail: TriggerDetail | null;
    summary?: TriggerSummary | null;
    isNew?: boolean;
    onSaved: (saved: TriggerDetail) => void;
    onDeleted: (triggerId: string) => void;
    onJumpToWorkflow: (workflowId: string) => void;
  } = $props();

  let draftId = $state('');
  let draftTitle = $state('');
  let draftWorkflowId = $state('');
  let draftTrigger = $state<TriggerDef | null>(null);
  let saving = $state(false);
  let ticking = $state(false);
  let confirmDelete = $state(false);
  let lastTick = $state<TriggerTickOutcome | null>(null);

  $effect(() => {
    confirmDelete = false;
    lastTick = null;
    if (detail) {
      draftId = detail.trigger_id;
      draftTitle = detail.title;
      draftWorkflowId = detail.workflow_id ?? '';
      draftTrigger = structuredClone($state.snapshot(detail.trigger));
    } else {
      draftId = '';
      draftTitle = '';
      draftWorkflowId = '';
      draftTrigger = null;
    }
  });

  function modelsForProvider(providerId: string) {
    return cockpit.providers.find((p) => p.id === providerId)?.models ?? [];
  }

  function toggleAllowedWorkflow(wfId: string) {
    if (!draftTrigger) return;
    if (draftTrigger.allowed_workflows.includes(wfId)) {
      draftTrigger.allowed_workflows = draftTrigger.allowed_workflows.filter((x) => x !== wfId);
    } else {
      draftTrigger.allowed_workflows = [...draftTrigger.allowed_workflows, wfId];
    }
  }

  async function handleSave(e: SubmitEvent) {
    e.preventDefault();
    if (!draftTrigger || saving || detail?.is_inline) return;
    const cleanId = draftId.trim();
    if (!cleanId) {
      cockpit.pushToast('Enter a trigger ID.', 'warning');
      return;
    }
    saving = true;
    try {
      const saved = await transport.saveTrigger(cleanId, {
        title: draftTitle.trim() || null,
        workflow_id: draftWorkflowId.trim() || null,
        trigger: draftTrigger
      });
      cockpit.pushToast(`Saved trigger "${saved.trigger_id}".`, 'success');
      onSaved(saved);
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      saving = false;
    }
  }

  async function handleDelete() {
    if (!detail || detail.is_inline) return;
    try {
      await transport.deleteTrigger(detail.trigger_id);
      cockpit.pushToast(`Deleted trigger "${detail.trigger_id}".`, 'info');
      onDeleted(detail.trigger_id);
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      confirmDelete = false;
    }
  }

  async function handleTickNow() {
    if (!detail || isNew || ticking) return;
    ticking = true;
    lastTick = null;
    try {
      lastTick = await transport.tickTrigger(detail.trigger_id);
      await cockpit.refreshTriggers();
      if (lastTick.error) {
        cockpit.pushToast(`Trigger tick error: ${lastTick.error}`, 'error');
      } else if (lastTick.fired_run_ids.length > 0) {
        cockpit.pushToast(
          `Trigger fired ${lastTick.fired_run_ids.length} run(s).`,
          'success'
        );
      } else {
        cockpit.pushToast('Trigger polled cleanly — no new runs fired.', 'info');
      }
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      ticking = false;
    }
  }
</script>

<div class="nasa-grid-canvas relative min-h-0 flex-1 overflow-y-auto">
  <CornerTicks inset={10} size={11} />

  <div class="relative z-10 mx-auto max-w-[780px] px-6 py-6">
    {#if !detail || !draftTrigger}
      <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-6">
        <FigurePlate title="FIG. 00 — TRIGGERS" meta="POLLING AUTOMATION" />
        <p class="mt-3 text-[13px] text-[var(--text-secondary)]">
          Select a trigger on the left or create a new standalone trigger under
          <span class="mc-mono text-[11.5px]">~/.config/cockpit/workflows/triggers/</span>.
        </p>
      </div>
    {:else}
      <form
        onsubmit={handleSave}
        class="space-y-5 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-5"
      >
        <FigurePlate
          title="FIG. 01 — TRIGGER CONFIG"
          meta={detail.is_inline ? 'INLINE WORKFLOW TRIGGER' : isNew ? 'NEW STANDALONE' : 'STANDALONE'}
        >
          {#snippet right()}
            <div class="flex items-center gap-2">
              {#if !isNew}
                <button
                  type="button"
                  disabled={ticking}
                  class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2 py-0.5 text-[10px] uppercase text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                  onclick={handleTickNow}
                >
                  <Icon name="zap" size={11} />
                  <span>{ticking ? 'POLLING…' : 'TICK NOW'}</span>
                </button>
              {/if}
              {#if detail.is_inline && detail.workflow_id}
                <button
                  type="button"
                  class="mc-mono rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-0.5 text-[10px] uppercase text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
                  onclick={() => onJumpToWorkflow(detail.workflow_id!)}
                >
                  Edit in Workflow
                </button>
              {/if}
            </div>
          {/snippet}
        </FigurePlate>

        <!-- Runtime telemetry bar -->
        {#if summary}
          <div class="grid grid-cols-3 gap-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-3 py-2 text-[11px]">
            <div>
              <div class="mc-label text-[9.5px] text-[var(--text-muted)]">STATUS</div>
              <div class="mc-mono mt-0.5 flex items-center gap-1.5 text-[var(--text-primary)]">
                <span
                  class="mc-lamp {summary.enabled
                    ? 'bg-[var(--accent-green)]'
                    : 'bg-[var(--text-muted)]'}"
                ></span>
                <span>{summary.enabled ? 'ENABLED' : 'PAUSED'} · {summary.every_minutes}M</span>
              </div>
            </div>
            <div>
              <div class="mc-label text-[9.5px] text-[var(--text-muted)]">LAST CHECK</div>
              <div class="mc-mono mt-0.5 text-[var(--text-secondary)]">
                {summary.last_checked_at ? formatRelativeTime(summary.last_checked_at) : 'Never'}
              </div>
            </div>
            <div>
              <div class="mc-label text-[9.5px] text-[var(--text-muted)]">LAST FIRED</div>
              <div class="mc-mono mt-0.5 text-[var(--text-secondary)]">
                {summary.last_fired_at ? formatRelativeTime(summary.last_fired_at) : 'Never'}
              </div>
            </div>
          </div>

          {#if summary.last_error}
            <div class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-2 text-[11px] text-[var(--accent-red)]">
              LAST ERROR: {summary.last_error}
            </div>
          {/if}
        {/if}

        {#if lastTick}
          <div class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-code)] px-3 py-2 text-[11px] text-[var(--text-secondary)]">
            <div class="text-[var(--text-primary)]">
              TICK @ {lastTick.checked_at} · FIRED: {lastTick.fired_run_ids.length}
            </div>
            {#if lastTick.error}
              <div class="mt-1 text-[var(--accent-red)]">ERROR: {lastTick.error}</div>
            {/if}
            {#if lastTick.skipped_reasons.length > 0}
              <div class="mt-1 text-[var(--text-muted)]">
                SKIPPED: {lastTick.skipped_reasons.join('; ')}
              </div>
            {/if}
          </div>
        {/if}

        {#if detail.is_inline}
          <p class="text-[12px] text-[var(--text-secondary)]">
            This trigger is declared inline inside workflow
            <span class="mc-mono text-[var(--text-primary)]">{detail.workflow_id}</span>. Open that
            workflow to modify its <span class="mc-mono">[trigger]</span> settings.
          </p>
        {/if}

        <fieldset disabled={detail.is_inline} class="space-y-4 disabled:opacity-75">
          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label for="trig-id" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                TRIGGER ID
              </label>
              <input
                id="trig-id"
                type="text"
                required
                disabled={!isNew || detail.is_inline}
                bind:value={draftId}
                placeholder="pr-comments-watch"
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] disabled:opacity-60"
              />
            </div>
            <div>
              <label for="trig-title" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                TITLE
              </label>
              <input
                id="trig-title"
                type="text"
                bind:value={draftTitle}
                placeholder="PR Comment Quiet-Window Poll"
                class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              />
            </div>
          </div>

          <label class="flex cursor-pointer items-center justify-between rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-3 py-2">
            <span class="mc-label text-[10.5px] text-[var(--text-primary)]">
              BACKGROUND POLLING ENABLED
            </span>
            <input type="checkbox" bind:checked={draftTrigger.enabled} />
          </label>

          <div>
            <label for="trig-cmd" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
              POLL SCRIPT COMMAND
            </label>
            <input
              id="trig-cmd"
              type="text"
              required
              bind:value={draftTrigger.command}
              placeholder="my-poller --json"
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            />
          </div>

          <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <div>
              <label for="trig-every" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                EVERY (MIN)
              </label>
              <input
                id="trig-every"
                type="number"
                min="1"
                bind:value={draftTrigger.every_minutes}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]"
              />
            </div>
            <div>
              <label for="trig-timeout" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                TIMEOUT (S)
              </label>
              <input
                id="trig-timeout"
                type="number"
                min="1"
                bind:value={draftTrigger.timeout_secs}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]"
              />
            </div>
            <div>
              <label for="trig-conc" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                MAX CONCURRENT
              </label>
              <input
                id="trig-conc"
                type="number"
                min="1"
                bind:value={draftTrigger.max_concurrent_runs}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]"
              />
            </div>
            <div>
              <label for="trig-win" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                WINDOW (HRS)
              </label>
              <input
                id="trig-win"
                type="number"
                min="1"
                bind:value={draftTrigger.window_hours}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]"
              />
            </div>
          </div>

          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label for="trig-ws" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                DEFAULT WORKSPACE PATH
              </label>
              <input
                id="trig-ws"
                type="text"
                value={draftTrigger.workspace_path ?? ''}
                oninput={(e) => {
                  if (draftTrigger) {
                    draftTrigger.workspace_path =
                      (e.currentTarget as HTMLInputElement).value || null;
                  }
                }}
                placeholder="/path/to/repo"
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)]"
              />
              {#if cockpit.workspaces.length > 0}
                <div class="mt-1 flex flex-wrap gap-1">
                  {#each cockpit.workspaces.slice(0, 4) as ws (ws.id)}
                    <button
                      type="button"
                      class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                      onclick={() => {
                        if (draftTrigger) draftTrigger.workspace_path = ws.root_path;
                      }}
                    >
                      {ws.name}
                    </button>
                  {/each}
                </div>
              {/if}
            </div>

            <div class="grid grid-cols-2 gap-2">
              <div>
                <label for="trig-prov" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                  PROVIDER
                </label>
                <select
                  id="trig-prov"
                  bind:value={draftTrigger.provider}
                  onchange={() => {
                    if (!draftTrigger) return;
                    const first = modelsForProvider(draftTrigger.provider)[0]?.model_id;
                    if (first) draftTrigger.model = first;
                  }}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)]"
                >
                  {#each cockpit.providers as p (p.id)}
                    <option value={p.id}>{p.id}</option>
                  {/each}
                </select>
              </div>
              <div>
                <label for="trig-model" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                  MODEL
                </label>
                <input
                  id="trig-model"
                  type="text"
                  required
                  bind:value={draftTrigger.model}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)]"
                />
              </div>
            </div>
          </div>

          <div class="grid grid-cols-1 gap-3 border-t border-[var(--line)] pt-3 sm:grid-cols-2">
            <div>
              <label for="trig-default-wf" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                DEFAULT WORKFLOW (OPTIONAL)
              </label>
              <select
                id="trig-default-wf"
                bind:value={draftWorkflowId}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)]"
              >
                <option value="">— Route via event.workflow_id —</option>
                {#each cockpit.workflows as wf (wf.id)}
                  <option value={wf.id}>{wf.id} · {wf.title}</option>
                {/each}
              </select>
            </div>
            <div>
              <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">
                ALLOWED WORKFLOWS
              </span>
              <div class="flex flex-wrap gap-1.5">
                {#each cockpit.workflows as wf (wf.id)}
                  {@const active = draftTrigger.allowed_workflows.includes(wf.id)}
                  <button
                    type="button"
                    class="mc-mono rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10.5px] transition-colors {active
                      ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                      : 'border-[var(--line)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-strong)]'}"
                    onclick={() => toggleAllowedWorkflow(wf.id)}
                  >
                    {active ? '✓ ' : '+ '}{wf.id}
                  </button>
                {/each}
              </div>
            </div>
          </div>
        </fieldset>

        {#if !detail.is_inline}
          <div class="flex items-center justify-between border-t border-[var(--line)] pt-3">
            <div>
              {#if !isNew}
                {#if confirmDelete}
                  <div class="flex items-center gap-1.5">
                    <span class="mc-mono text-[10.5px] text-[var(--accent-red)]">Delete file?</span>
                    <button
                      type="button"
                      class="mc-mono rounded-[var(--radius-ctrl)] bg-[var(--btn-danger-bg)] px-2.5 py-1 text-[10.5px] uppercase text-[var(--btn-danger-text)]"
                      onclick={handleDelete}
                    >
                      Confirm
                    </button>
                    <button
                      type="button"
                      class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-1 text-[10.5px] uppercase text-[var(--text-secondary)]"
                      onclick={() => (confirmDelete = false)}
                    >
                      Cancel
                    </button>
                  </div>
                {:else}
                  <button
                    type="button"
                    class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2.5 py-1 text-[10.5px] uppercase text-[var(--text-muted)] hover:border-[var(--accent-red-border)] hover:text-[var(--accent-red)]"
                    onclick={() => (confirmDelete = true)}
                  >
                    <Icon name="trash" size={11} />
                    <span>Delete</span>
                  </button>
                {/if}
              {/if}
            </div>

            <button
              type="submit"
              disabled={saving}
              class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3.5 py-1.5 text-[10.5px] text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
            >
              <Icon name="check" size={12} />
              <span>{saving ? 'SAVING…' : 'SAVE TRIGGER'}</span>
            </button>
          </div>
        {/if}
      </form>
    {/if}
  </div>
</div>
