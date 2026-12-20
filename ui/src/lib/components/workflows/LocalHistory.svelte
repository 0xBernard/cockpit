<script lang="ts">
  import { onMount } from 'svelte';
  import { transport } from '$lib/transport/client';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { LocalRun, RunAction } from '$lib/types/localRuns';
  import Icon from '../Icon.svelte';
  import { dateTime, modeLabels } from './localRuns';

  let { initial, onWorkflow }: { initial?: LocalRun; onWorkflow: (id: string) => void } = $props();
  let runs = $state<LocalRun[]>([]);
  let unreadable = $state<LocalRun[]>([]);
  let selected = $state('');
  let active = $derived(runs.find(run => run.id === selected) ?? runs[0]);
  let message = $state('');
  let loading = $state(false);
  let sending = $state(false);
  let stopping = $state('');
  let revision = 0;
  let listRevision = 0;
  let refreshQueued = false;
  let confirmation = $state('');
  let actionError = $state('');
  let opening = $state('');

  function workspace(run: LocalRun) {
    return cockpit.workspaces.find(w => w.id === run.workspace_id)?.name ?? run.workspace_id;
  }

  async function refresh(force = false) {
    if (sending || loading) {
      refreshQueued = true;
      return;
    }
    refreshQueued = false;
    loading = true;
    const token = ++revision;
    try {
      const result = await transport.localRunsSince(force ? 0 : listRevision);
      if (token !== revision) return;
      listRevision = result.revision;
      message = '';
      const list = result.runs;
      if (!list) return;
      unreadable = list.filter(r => r.status === 'unavailable');
      runs = list.filter(r => r.status !== 'unavailable').sort((a,b) => b.created_at - a.created_at);
      // Avoid changing the selected run while a user is reading it or confirming Stop.
      if (!runs.some(r => r.id === selected)) selected = runs[0]?.id ?? '';
      message = '';
    } catch (e) {
      if (token === revision) message = 'Could not refresh stacks. ' + String(e);
    } finally {
      if (token === revision) {
        loading = false;
        if (refreshQueued) void refresh(true);
      }
    }
  }

  async function inspectWorkflow(id: string) {
    actionError = '';
    if (cockpit.workflowRuns.some(run => run.id === id)) {
      onWorkflow(id);
      return;
    }
    const stack = selected;
    opening = id;
    const loaded = await cockpit.loadWorkflowRun(id);
    if (opening !== id || selected !== stack) return;
    opening = '';
    if (!loaded) {
      actionError = cockpit.detailErrors.get(id) || 'This workflow run is unavailable. Refresh and try again.';
      return;
    }
    onWorkflow(id);
  }

  async function act(run: LocalRun, action: RunAction) {
    if (sending) return;
    ++revision;
    sending = true;
    confirmation = `Sending ${action}…`;
    loading = false;
    actionError = '';
    try {
      const result = await transport.controlLocalRun(run.id, action);
      runs = runs.map(r => r.id === result.id ? result : r);
      confirmation = `Daemon acknowledged ${action}.`;
    } catch (e) {
      confirmation = '';
      actionError = `Could not confirm ${action}. Check the stack status before retrying. ${String(e)}`;
    } finally {
      sending = false;
      stopping = '';
      void refresh(true);
    }
  }

  onMount(() => {
    if (initial) { selected = initial.id; runs = [initial]; }
    void refresh();
    let debounce: ReturnType<typeof setTimeout>;
    const changed = () => {
      if (document.hidden) return;
      clearTimeout(debounce);
      debounce = setTimeout(() => void refresh(), 250);
    };
    const reconnected = () => { if (!document.hidden) void refresh(true); };
    const unsubscribe = transport.subscribeResync(reconnected);
    const workflow = transport.subscribeWorkflowEvents(changed);
    document.addEventListener('visibilitychange', changed);
    const timer = setInterval(changed, 15000);
    return () => {
      ++revision;
      opening = '';
      clearTimeout(debounce);
      clearInterval(timer);
      unsubscribe();
      void workflow.then(stop => stop());
      document.removeEventListener('visibilitychange', changed);
    };
  });
</script>

<section class="local-history" aria-label="Stack history">
  <div class="row">
    <select aria-label="Select stack" value={active?.id ?? ''} class="grow" disabled={!runs.length || sending}
      onchange={e => { selected = e.currentTarget.value; opening = ''; stopping = ''; actionError = ''; confirmation = ''; }}>
      {#each runs as run (run.id)}
        <option value={run.id}>{workspace(run)} · {run.external_task_id ? run.external_task_id + ' · ' : ''}{run.items[0]?.title} · {run.status} · {dateTime(run.created_at)}</option>
      {/each}
    </select>
    <button class="run-control" aria-label="Refresh stacks" onclick={() => refresh(true)} disabled={loading || sending}>
      <Icon name="refresh" size={14} class={loading ? 'animate-spin' : ''} />
    </button>
  </div>
  {#if confirmation}<p role="status">{confirmation}</p>{/if}
  {#if message || actionError}<p role="alert">{actionError} {message}</p>{/if}
  {#each unreadable as record (record.id)}
    <p role="alert">{record.reason} Stack {record.id}</p>
  {/each}
  {#if active}
    {@const run = active}
    {@const paused = run.status === 'paused'}
    {@const stoppable = ['running','queued','scheduled','paused'].includes(run.status)}
    <div class="row">
      <span class="run-status" data-state={run.status} aria-live="polite">{run.status}{run.phase ? ' · ' + run.phase : ''}</span>
      <span class="run-caption">{run.items.filter(i => i.status === 'verified').length} / {run.items.length} plans complete</span>
      {#if stoppable}
        <div class="row ml-auto">
          {#if stopping === run.id}
            <span>Stop permanently?</span>
            <button class="run-control" disabled={sending} onclick={() => stopping = ''}>Cancel</button>
            <button class="run-control danger" disabled={sending} onclick={() => act(run,'stop')}>Stop run</button>
          {:else}
            <button class="run-control" disabled={sending} onclick={() => act(run,paused ? 'resume' : 'pause')}>
              {paused ? 'Resume' : run.status === 'running' ? 'Pause after plan' : 'Pause'}
            </button>
            <button class="run-control danger" disabled={sending} onclick={() => stopping = run.id}>Stop</button>
          {/if}
        </div>
      {/if}
    </div>
    {#if run.external_task_id}<p>External task ID <code>{run.external_task_id}</code></p>{/if}
    <p>{run.workflow_title} · {modeLabels[run.mode]} · {dateTime(run.start_at)} to {dateTime(run.stop_at)}</p>
    {#if run.reason}<p role="status">{run.reason}</p>{/if}
    {#each run.items as item, i}
      <article class="run-panel">
        <header class="run-rule">
          <strong>{i+1}. {item.title}</strong>
          <span class="run-status" data-state={item.status}>
            {item.status === 'verified' ? run.mode === 'read_only' ? 'Completed' : 'Branch saved' : item.status}
          </span>
        </header>
        <div class="flow">
          {#if item.summary}<p class="summary">{item.summary}</p>{/if}
          {#if item.reason && item.reason !== run.reason}<p role="status">{item.reason}</p>{/if}
          {#if item.manual_checks.length}
            <strong class="mt-1">What to test</strong>
            <ul class="list-disc pl-5">{#each item.manual_checks as check}<li>{check}</li>{/each}</ul>
          {/if}
          <span class="run-caption">{item.completed}/{item.total} steps
            {#if item.checks_total} · {item.checks_passed}/{item.checks_total} checks passed{/if}
          </span>
          {#if item.branch}
            <p class="row mc-mono text-xs">
              <Icon name="git-branch" size={13} /> {item.branch}
              {#if item.head}<span title={item.head}>· {item.head.slice(0,12)}</span>{/if}
            </p>
          {/if}
          {#if item.workflow_run_id}
            {@const id = item.workflow_run_id}
            {@const waiting = cockpit.workflowRuns.find(w => w.id === id)?.status === 'awaiting_decision'}
            <div class="row">
              <button class="run-control" class:primary={waiting} disabled={opening === id} onclick={() => inspectWorkflow(id)}>
                {opening === id ? 'Opening…' : waiting ? 'Review decision' : 'Open workflow'}
              </button>
            </div>
          {/if}
        </div>
      </article>
    {/each}
    <p class="mc-mono text-xs">Stack {run.id}</p>
  {:else if !message && !unreadable.length}
    <p>{loading ? 'Loading stacks…' : 'No stacks yet. Choose Stack plans to get started.'}</p>
  {/if}
</section>

<style>
  .local-history {display:grid; gap:12px; grid-template-columns:minmax(0,1fr); overflow-wrap:anywhere}
  .row {display:flex; gap:8px; flex-wrap:wrap; align-items:center}
  .flow {display:grid; grid-template-columns:minmax(0,1fr); gap:7px; padding:14px}
  header {background:var(--bg-elevated)}
  article:has([data-state=verified]) {border-left:2px solid var(--accent-green)}
  select {min-width:0; width:0; border:1px solid var(--border-strong); padding:7px; background:var(--bg-input)}
  p,li {color:var(--text-secondary)}
  p.summary {white-space:pre-wrap; color:var(--text-primary)}
  [role=alert], [role=status], .run-status:is([data-state=blocked],[data-state=uncertain],[data-state=paused],[data-state=missed]) {color:var(--accent-amber-badge)}
  .run-status[data-state=verified] {color:var(--accent-green)}
</style>
