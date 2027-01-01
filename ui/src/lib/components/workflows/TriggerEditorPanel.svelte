<script lang="ts">
  import { requirePins } from '$lib/modelPolicy';
  import { triggerInterval } from '$lib/utils/workflows';
  import TriggerRunSettings from './TriggerRunSettings.svelte';
  import CornerTicks from '$lib/components/CornerTicks.svelte';
  import FigurePlate from '$lib/components/FigurePlate.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type {
    TriggerDef,
    TriggerDetail,
    TriggerSummary,
    WorkflowSummary,
    TriggerTickOutcome
  } from '$lib/types/cockpit';
  import { formatRelativeTime } from '$lib/utils/format';

  let {
    detail,
    summary = null,
    isNew = false,
    busy,
    onDirty,
    onSaving,
    onSaved,
    onDeleted,
    onJumpToWorkflow
  }: {
    detail: TriggerDetail | null;
    summary?: TriggerSummary | null;
    isNew?: boolean;
    busy: boolean;
    onDirty: (dirty: boolean) => void;
    onSaving: (saving: boolean) => void;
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

  let changed = $derived(Boolean(detail && (isNew ||
    draftId !== detail.trigger_id || draftTitle !== detail.title ||
    draftWorkflowId !== (detail.workflow_id ?? '') ||
    JSON.stringify(draftTrigger) !== JSON.stringify(detail.trigger))));
  $effect(() => onDirty(changed));

  let choices = $state<WorkflowSummary[]>([]);
  let loadingChoices = $state(false);
  let workspace = $derived(cockpit.workspaces.find((ws) =>
    draftTrigger?.workspace_id ? ws.id === draftTrigger.workspace_id :
      ws.root_path === draftTrigger?.workspace_path?.trim().replace(/[\\/]+$/, '')
  ));
  let workspaceId = $derived(workspace?.id ?? null);

  $effect(() => {
    const target = workspaceId;
    let disposed = false;
    if (!cockpit.isDesktop) {
      choices = cockpit.workflows.filter((wf) => wf.scope !== 'workspace' || wf.workspace_id === target);
      return;
    }
    choices = [];
    loadingChoices = true;
    void transport.listWorkflows(target)
      .then((workflows) => { if (!disposed) choices = workflows; })
      .catch((error) => { if (!disposed) cockpit.pushToast(String(error), 'error'); })
      .finally(() => { if (!disposed) loadingChoices = false; });
    return () => { disposed = true; };
  });

  function setPath(path: string) {
    if (!draftTrigger) return;
    draftTrigger.workspace_id = null;
    draftTrigger.workspace_path = path || null;
  }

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
    onSaving(true);
    try {
      const saved = await transport.saveTrigger(cleanId, {
        create_only: isNew,
        source_toml: detail?.raw_toml,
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
      onSaving(false);
    }
  }

  async function handleDelete() {
    if (!detail || detail.is_inline) return;
    onSaving(true);
    try {
      await transport.deleteTrigger(detail.trigger_id);
      cockpit.pushToast(`Deleted trigger "${detail.trigger_id}".`, 'info');
      onDeleted(detail.trigger_id);
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      onSaving(false);
      confirmDelete = false;
    }
  }

  async function handleTickNow() {
    if (!detail?.trigger.enabled || changed || isNew || ticking) return;
    ticking = true;
    lastTick = null;
    try {
      requirePins(detail.trigger.provider, detail.trigger.model);
      lastTick = await transport.tickTrigger(detail.trigger_id);
      await cockpit.refreshTriggers();
      if (lastTick.error) {
        cockpit.pushToast(`Trigger tick error: ${lastTick.error}`, 'error');
      } else if (lastTick.skipped_reasons.includes('disabled')) {
        cockpit.pushToast('Trigger is paused. No command ran.', 'info');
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
      </div>
    {:else}
      <form
        inert={busy}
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
                  disabled={ticking || changed || !detail.trigger.enabled}
                  title={changed ? 'Save changes before running' : !detail.trigger.enabled
                    ? 'Enable and save the trigger first'
                    : 'Execute the saved command. This can start real workflows.'}
                  class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2 py-0.5 text-[10px] uppercase text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                  onclick={handleTickNow}
                >
                  <Icon name="zap" size={11} />
                  <span>{ticking ? 'RUNNING…' : 'RUN TRIGGER NOW'}</span>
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

        {#if !isNew}
          <p class="text-xs text-[var(--text-secondary)]">
            {detail.trigger.enabled
              ? 'Run trigger now executes the saved command and can start live workflows.'
              : 'This trigger is paused. Enable and save it to run the command.'}
          </p>
        {/if}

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
                <span>{summary.enabled ? 'ENABLED' : 'PAUSED'} · {triggerInterval(summary)}</span>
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

          {#if summary.poll_v1}
            <p class="text-xs text-[var(--text-secondary)]">
              {summary.poll_v1.route ?? summary.trigger_id} · {summary.poll_v1.reason.replaceAll('_', ' ')} · Last upstream contact
              {summary.last_upstream_at ? formatRelativeTime(summary.last_upstream_at) : 'unknown'}
              {#if summary.poll_v1.next_eligible_at}
                · Eligible {new Date(summary.poll_v1.next_eligible_at).toLocaleString()}
              {/if}
            </p>
          {/if}
          {#if summary.window_counts && summary.max_runs_per_window}
            {#each Object.entries(summary.window_counts) as [workflow, count]}
              <p class="text-xs text-[var(--text-secondary)]">{workflow} · {count ?? 'Unknown'} / {summary.max_runs_per_window} runs in {summary.window_hours}h</p>
            {/each}
          {/if}
          {#if summary.pending_handbacks}
            <p role="alert">{summary.pending_handbacks} unconfirmed lease returns</p>
          {/if}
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
            Inline · {detail.workflow_id}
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
                class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              />
            </div>
          </div>

          <label class="flex cursor-pointer items-center justify-between rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-3 py-2">
            <span class="mc-label text-[10.5px] text-[var(--text-primary)]">
              TRIGGER ENABLED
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
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            />
          </div>

          <div class="grid grid-cols-2 gap-3 sm:grid-cols-3">
            <div>
              {#if draftTrigger.managed_poll_seconds != null}
                <label for="trig-every" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                  MANAGED POLL
                </label>
                <input
                  id="trig-every"
                  readonly
                  value={triggerInterval(draftTrigger)}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]"
                />
              {:else}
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
              {/if}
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
          </div>

          <TriggerRunSettings trigger={draftTrigger} update={(patch) => {
            if (draftTrigger) Object.assign(draftTrigger, patch);
          }} />

          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label for="trig-ws" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                DEFAULT WORKSPACE PATH
              </label>
              <input
                id="trig-ws"
                type="text"
                value={workspace?.root_path ?? draftTrigger.workspace_path ?? ''}
                oninput={(e) => setPath(e.currentTarget.value)}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)]"
              />
              {#if draftTrigger.workspace_id && !workspace}
                <p class="text-xs text-[var(--accent-amber-badge)]">Unknown workspace ID {draftTrigger.workspace_id}</p>
              {/if}
              {#if cockpit.workspaces.length > 0}
                <div class="mt-1 flex flex-wrap gap-1">
                  {#each cockpit.workspaces as ws (ws.id)}
                    <button
                      type="button"
                      class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                      onclick={() => {
                        setPath(ws.root_path);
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
                  id="trig-prov" required
                  bind:value={draftTrigger.provider}
                  onchange={(e) => {
                    if (!draftTrigger) return;
                    draftTrigger.model = '';
                  }}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)]"
                >
                  <option value="" disabled>Choose a provider</option>
                  {#if draftTrigger.provider && !cockpit.providers.some(p => p.id === draftTrigger?.provider)}
                    <option disabled value={draftTrigger.provider}>Unavailable provider</option>
                  {/if}
                  {#each cockpit.providers as p (p.id)}
                    <option value={p.id} disabled={!p.enabled}>{p.id}</option>
                  {/each}
                </select>
              </div>
              <div>
                <label for="trig-model" class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">
                  MODEL
                </label>
                <input
                  id="trig-model"
                  type="text" list="trig-models"
                  required
                  bind:value={draftTrigger.model}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)]"
                />
                <datalist id="trig-models">
                  {#each modelsForProvider(draftTrigger.provider) as model}
                    <option value={model.model_id}></option>
                  {/each}
                </datalist>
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
                disabled={loadingChoices}
                value={draftWorkflowId}
                onchange={(e) => (draftWorkflowId = e.currentTarget.value)}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)]"
              >
                <option value="">— Route via event.workflow_id —</option>
                {#if draftWorkflowId && !choices.some((wf) => wf.id === draftWorkflowId)}
                  <option value={draftWorkflowId}>{draftWorkflowId} · {loadingChoices ? 'loading' : 'unavailable here'}</option>
                {/if}
                {#each choices as wf (wf.id)}
                  <option value={wf.id}>{wf.id} · {wf.title}</option>
                {/each}
              </select>
            </div>
            <div>
              <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">
                ALLOWED WORKFLOWS
              </span>
              <div class="flex flex-wrap gap-1.5">
                {#if !loadingChoices}
                  {#each draftTrigger.allowed_workflows.filter((id) => !choices.some((wf) => wf.id === id)) as id}
                    <button type="button" class="border border-[var(--accent-amber-border)] px-2 py-1 text-xs text-[var(--accent-amber-badge)]"
                      onclick={() => toggleAllowedWorkflow(id)}>Remove {id} (unavailable here)</button>
                  {/each}
                {/if}
                {#each choices as wf (wf.id)}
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
