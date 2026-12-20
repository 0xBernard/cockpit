<script lang="ts">
  import { tick } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { WorkflowRun } from '$lib/types/cockpit';
  import { formatUsd } from '$lib/utils/format';
  import DecisionGateCard from '../DecisionGateCard.svelte';
  import Icon from '../Icon.svelte';
  import RunStep from './RunStep.svelte';
  import { activeGate, canResumeRun, elapsed, runEnd, runLabels, stepUsage, timeline, totals } from './runTimeline';

  let { run, workspace }: { run: WorkflowRun; workspace: string } = $props();
  let now = $state(Date.now());
  let pinned = $state<number | null>(null);
  let attemptId = $state('');
  let inspector = $state<HTMLElement>();
  let confirmation: HTMLDialogElement;
  let action = $state<'abort' | 'resume'>('abort');
  let busy = $derived(cockpit.pendingRunActions.has(run.id));

  let rows = $derived(timeline(run));
  let gate = $derived(activeGate(run));
  let focusIndex = $derived(gate?.step_idx ?? Math.min(run.current_step_idx, rows.at(-1)?.index ?? 0));
  let selected = $derived(rows.find((row) => row.index === (pinned ?? focusIndex)) ?? rows.at(-1));
  let attempt = $derived(selected?.attempts.find((step) => step.id === attemptId) ?? selected?.latest);
  let reviewing = $derived(Boolean(gate && attempt?.id === gate.id));
  let finished = $derived(rows.filter((row) => ['completed', 'skipped', 'overridden'].includes(row.state)).length);
  let retries = $derived(run.steps.filter((s) => s.step_kind !== 'gate' && s.attempt > 1).length);
  let session = $derived(cockpit.sessions.find((s) => s.id === run.session_id));
  let messages = $derived(new Map(session?.messages.map((message) => [message.id, message])));
  let usage = $derived(totals(run.steps, messages, cockpit.providers));
  let end = $derived(runEnd(run));
  let interrupted = $derived(run.status === 'interrupted' || run.status === 'unknown');
  let resumable = $derived(canResumeRun(run));
  let abortable = $derived(interrupted || run.status === 'running' || run.status === 'awaiting_decision');
  let detailError = $derived(cockpit.detailErrors.get(run.id));

  $effect(() => {
    if (end) return;
    const timer = setInterval(() => { now = Date.now(); }, 1000);
    return () => clearInterval(timer);
  });

  async function inspect(index: number | null) {
    pinned = index;
    attemptId = '';
    await tick();
    if (inspector && inspector.getBoundingClientRect().top >= window.innerHeight - 100) {
      inspector.scrollIntoView({ block: 'start' });
    }
  }

  function confirmAction(next: 'abort' | 'resume') {
    action = next;
    confirmation.showModal();
  }

  async function submitAction() {
    if (busy) return;
    confirmation.close();
    if (action === 'resume' && resumable) {
      await cockpit.resumeWorkflow(run.id, run.status === 'unknown');
      await inspect(null);
    } else if (action === 'abort' && abortable) {
      await cockpit.abortWorkflow(run.id);
    }
  }
</script>

<div class="h-full overflow-y-auto" aria-label="Run details" role="region">
  <div class="run-sheet">
    <div class="run-panel">
      <div class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] px-4 py-2.5">
        <div class="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-[var(--text-secondary)]">
          <span class="run-status" role="status" data-state={run.status}>{runLabels[run.status]}</span>
          <span class="flex min-w-0 items-center gap-1.5"><Icon name="folder" size={12} /><span class="truncate">{workspace}</span></span>
          <span class="mc-mono text-[11px] text-[var(--text-muted)]">#{run.id.slice(-6)}</span>
        </div>
        <div class="flex flex-wrap gap-1.5">
          <button class="run-control" onclick={() => cockpit.openRunSession(run)}>
            <Icon name="message" size={13} /> Open session
          </button>
          {#if abortable}
            <button class="run-control danger" disabled={busy} onclick={() => confirmAction('abort')}>Abort</button>
            {#if busy}<span class="self-center text-xs" role="status">Awaiting confirmation…</span>{/if}
          {/if}
        </div>
      </div>
      <div class="px-4 py-3.5">
        <h2 class="nasa-title text-[21px] leading-tight">{run.workflow_title}</h2>
        <p class="mt-1.5 max-h-28 overflow-y-auto whitespace-pre-wrap text-[13px] leading-relaxed text-[var(--text-secondary)]">{run.user_goal}</p>
      </div>
      {#if run.summary_only || detailError}
        <div class="flex items-center gap-3 px-4 pb-3 text-xs" role="status">
          {#if run.current_step_id}<span class="mc-mono">{run.current_step_id}</span>{/if}
          {#if detailError}
            Run details unavailable.
            <button class="run-control" onclick={() => cockpit.loadWorkflowRun(run.id)}>Retry</button>
          {:else}
            {gate ? 'Refreshing decision…' : 'Loading run details…'}
          {/if}
        </div>
      {:else}
      <dl class="metrics">
        <div><dt>Steps done</dt><dd>{finished} <span>/ {rows.length}</span></dd></div>
        <div><dt>Elapsed</dt><dd>{elapsed(run.created_at, end, now)}</dd></div>
        <div title="Total input and output tokens across all skill attempts">
          <dt>Tokens</dt>
          <dd>{usage.estimated ? '≈' : ''}{usage.tokens?.toLocaleString() ?? '—'}{usage.partial && usage.tokens !== null ? '+' : ''}</dd>
        </div>
        <div title="Estimate using current provider prices. Shown only when all skill attempts have usage and pricing.">
          <dt>Est. cost</dt><dd>{formatUsd(usage.cost)}</dd>
        </div>
      </dl>
      <details class="metadata">
        <summary class="run-caption">Run details · {new Date(run.created_at).toLocaleString()}</summary>
        <dl>
          <dt>Run ID</dt><dd>{run.id}</dd>
          <dt>Workflow</dt><dd>{run.workflow_id}</dd>
          <dt>Session</dt><dd>{session?.title || run.session_id}</dd>
          {#if run.trigger_dedupe_key}<dt>Trigger key</dt><dd>{run.trigger_dedupe_key}</dd>{/if}
          {#if run.worktree_branch}<dt>Branch</dt><dd>{run.worktree_branch}</dd>{/if}
          {#if run.worktree_path}<dt>Worktree</dt><dd>{run.worktree_path}</dd>{/if}
          {#if run.run_dir}<dt>Run folder</dt><dd>{run.run_dir}</dd>{/if}
          {#if run.completed_at}<dt>Finished</dt><dd>{new Date(run.completed_at).toLocaleString()}</dd>{/if}
          {#if usage.skills}
            <dt>Skill usage</dt>
            <dd>
              {#if usage.tokens !== null}
                {usage.input.toLocaleString()} in · {usage.output.toLocaleString()} out
                {usage.partial ? ' · partial reporting' : ''}{usage.estimated ? ' · estimated' : ''}
              {:else}
                No usage reported
              {/if}
            </dd>
            <dt>Pricing</dt>
            <dd>{usage.cost === null ? 'Usage or provider rates unavailable for one or more attempts.' : 'Estimate at current input and output prices across all attempts.'}</dd>
          {/if}
        </dl>
        {#if run.approved_plan_md}
          <details><summary>Approved plan</summary><pre class="run-log">{run.approved_plan_md}</pre></details>
        {/if}
      </details>
      {/if}
    </div>

    {#if !run.summary_only && interrupted && !resumable}
      <div class="recovery">
        <div class="min-w-0">
          <strong>Stack interrupted</strong>
          <p>Check the failed step and any edits in the worktree before starting a new stack. This workflow can't resume separately.</p>
        </div>
      </div>
    {:else if resumable}
      <div class="recovery">
        <div class="min-w-0">
          <strong>{run.status === 'unknown' ? 'Verify the last step before resuming' : 'Execution interrupted'}</strong>
          <p>{run.status === 'unknown'
            ? 'This step may have changed files or external systems. Check what happened before repeating it.'
            : 'Inspect the output below. Resuming retries the interrupted step.'}</p>
        </div>
        <button class="run-control primary shrink-0" disabled={busy} onclick={() => confirmAction('resume')}>
          <Icon name="refresh" size={13} /> {run.status === 'unknown' ? 'Review & resume' : 'Resume run'}
        </button>
      </div>
    {/if}

    {#if !run.summary_only || gate}
    <div class="panes">
      <section class="run-panel" aria-label="Step timeline">
        <div class="run-rule">
          <h3 class="run-caption">Execution</h3>
          {#if (pinned !== null || attemptId) && (gate || run.status === 'running')}
            <button class="text-xs text-[var(--accent-amber-badge)] underline" onclick={() => inspect(null)}>
              {gate ? 'Review decision' : 'Follow live'}
            </button>
          {:else}
            <span class="run-caption">{retries} {retries === 1 ? 'retry' : 'retries'}</span>
          {/if}
        </div>
        <ol>
          {#each rows as row (row.index)}
            {@const step = row.latest}
            {@const info = step && stepUsage(step, messages.get(step.assistant_message_id ?? ''))}
            {@const provider = info?.provider ?? (row.definition?.kind === 'skill' ? row.definition.provider : null)}
            {@const count = row.attempts.filter((s) => !s.is_escalation).length}
            <li>
              <button class="step" data-state={row.state} aria-pressed={selected?.index === row.index}
                onclick={() => inspect(row.index === focusIndex ? null : row.index)}>
                <span class="node">
                  {#if row.state === 'completed'}
                    <Icon name="check" size={14} />
                  {:else if row.state === 'awaiting_decision'}
                    <Icon name="shield" size={13} />
                  {:else if row.state === 'running'}
                    <Icon name="activity" size={14} />
                  {:else if row.state === 'pending' || row.state === 'skipped'}
                    {String(row.index + 1).padStart(2, '0')}
                  {:else}
                    <Icon name="alert" size={13} />
                  {/if}
                </span>
                <span class="min-w-0">
                  <span class="block text-[13px] font-medium leading-snug">{row.title}</span>
                  <span class="mt-1 flex flex-wrap gap-x-1.5 text-[11px] text-[var(--text-muted)]">
                    <span class="step-state">{row.state === 'awaiting_decision' ? (step?.is_escalation ? 'Failed · review' : 'Decision needed') : row.state}</span>
                    <span>· {provider || row.kind}</span>
                    {#if count > 1}<span>· ×{count}</span>{/if}
                  </span>
                </span>
                <span class="mc-mono text-[11px] text-[var(--text-secondary)]">
                  {step && row.state !== 'pending' ? elapsed(step.started_at, step.ended_at ?? end, now) : '—'}
                </span>
              </button>
            </li>
          {:else}
            <li class="p-4 text-sm text-[var(--text-secondary)]">No steps recorded.</li>
          {/each}
        </ol>
      </section>

      <section class="min-w-0" bind:this={inspector} aria-label="Step inspector">
        {#if selected}
          <div class="run-panel">
            <div class="run-rule">
              <h3 class="run-caption">Step {String(selected.index + 1).padStart(2, '0')} · {selected.kind}</h3>
              {#if selected.attempts.length > 1}
                <div class="run-dropdown">
                  <select class="run-select" aria-label="Step attempt" value={attempt?.id}
                    onchange={(e) => {
                      const id = e.currentTarget.value;
                      if (selected?.index === focusIndex && selected?.latest?.id === id) {
                        void inspect(null);
                      } else {
                        pinned = selected?.index ?? null;
                        attemptId = id;
                      }
                    }}>
                    {#each selected.attempts as record (record.id)}
                      <option value={record.id}>{record.is_escalation ? 'Review' : 'Attempt'} {record.attempt} · {record.status.replaceAll('_', ' ')}</option>
                    {/each}
                  </select>
                  <Icon name="chevron-down" />
                </div>
              {:else if attempt}
                <span class="run-caption">Attempt {attempt.attempt}</span>
              {/if}
            </div>
            {#if !reviewing}
              {#key attempt?.id ?? selected.index}
                <RunStep row={selected} step={attempt} message={messages.get(attempt?.assistant_message_id ?? '')} {now} {end} />
              {/key}
            {/if}
          </div>
        {/if}
        {#if gate}
          <!-- Preserve typed answers while the reviewer inspects upstream output. -->
          <div hidden={!reviewing}>
            <DecisionGateCard {run} {gate} />
          </div>
        {/if}
      </section>
    </div>
    {/if}
  </div>
</div>

<dialog bind:this={confirmation} class="confirm-run" aria-labelledby="run-action-title">
  <h3 id="run-action-title" class="text-base font-semibold">
    {action === 'abort' ? 'Abort this workflow?' : 'Retry the current step?'}
  </h3>
  <p class="my-2 text-[13px] text-[var(--text-secondary)]">{run.workflow_title} · {workspace} · #{run.id.slice(-6)}</p>
  <p class="text-[13px]">
    {action === 'abort' ? 'This stops the run. Changes already made will remain.'
      : run.status === 'unknown' ? 'Only continue after checking for side effects. Repeating this step may duplicate changes.'
      : 'The workflow will continue from the interrupted step.'}
  </p>
  <div class="mt-5 flex justify-end gap-2">
    <button class="run-control" onclick={() => confirmation.close()}>Cancel</button>
    <button class="run-control" class:danger={action === 'abort'} class:primary={action === 'resume'}
      onclick={submitAction} disabled={busy}>
      {action === 'abort' ? 'Abort run' : run.status === 'unknown' ? 'I checked, resume' : 'Retry step'}
    </button>
  </div>
</dialog>

<style>
  .run-sheet { padding: clamp(12px, 2cqw, 28px); max-width: 1400px; margin: auto; overflow-wrap: anywhere; }
  .metrics { display: grid; grid-template-columns: repeat(4, 1fr); background: var(--bg-elevated); border-top: 1px solid var(--border-strong); }
  .metrics > div { padding: 11px 16px; border-right: 1px solid var(--border-strong); }
  .metrics > div:last-child { border: none; }
  .metrics dt { font: 500 10.5px var(--font-mono); text-transform: uppercase; letter-spacing: .05em; color: var(--text-muted); }
  .metrics dd { font: 500 18px var(--font-mono); margin-top: 4px; }
  .metrics span { font-size: 14px; color: var(--text-muted); }
  .metadata { padding: 9px 16px; border-top: 1px solid var(--line); color: var(--text-secondary); font-size: 12px; }
  .metadata dl { display: grid; grid-template-columns: max-content 1fr; gap: 7px 16px; margin: 12px 0 6px; }
  .metadata dd { font-family: var(--font-mono); color: var(--text-primary); }
  .panes { margin-top: 14px; display: grid; gap: 14px; grid-template-columns: minmax(232px, 39%) minmax(0, 1fr); align-items: start; }
  .step {
    display: grid; grid-template-columns: 24px minmax(0,1fr) auto; align-items: center; gap: 10px;
    padding: 13px 12px; width: 100%; text-align: left; border-left: 2px solid transparent;
  }
  li + li { border-top: 1px solid var(--line); }
  .step:hover { background: var(--bg-hover); }
  .step[aria-pressed='true'] { background: var(--bg-active); border-left-color: var(--active-rail); }
  .step-state { text-transform: capitalize; color: var(--status-ink); }
  .node {
    display: grid; place-items: center; width: 24px; height: 24px; border-radius: 50%;
    color: var(--status-ink); font: 10px var(--font-mono);
    border: 1px solid color-mix(in srgb, var(--status-ink) 55%, transparent);
    background: color-mix(in srgb, var(--status-ink) 7%, transparent);
  }
  .recovery { display: flex; align-items: center; flex-wrap: wrap; gap: 12px; margin-top: 14px; padding: 14px;
    background: var(--bg-surface); border: 1px solid var(--accent-amber-border); font-size: 13px; }
  .recovery > div { flex: 1 1 235px; }
  .recovery strong { color: var(--accent-amber-badge); }
  .recovery p { color: var(--text-secondary); }
  .confirm-run { margin: auto; max-width: min(420px, 92vw); padding: 20px; background: var(--bg-elevated); color: var(--text-primary); border: 1px solid var(--border-interactive); }
  .confirm-run::backdrop { background: rgb(0 0 0 / 60%); }
  @container (max-width: 660px) {
    .panes { grid-template-columns: 1fr; }
    .metrics > div { padding: 10px; }
    .metrics dd { font-size: 15px; }
  }
  @container (max-width: 448px) {
    .metrics { grid-template-columns: repeat(2, 1fr); }
  }
</style>
