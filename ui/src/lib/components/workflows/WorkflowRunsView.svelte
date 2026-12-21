<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from '../Icon.svelte';
  import LocalRuns from './LocalRuns.svelte';
  import RunDetail from './RunDetail.svelte';
  import { needsAttention, runLabels, runOrder } from './runTimeline';
  import './runs.css';

  let query = $state('');
  let project = $state('');
  let filter = $state('');
  let showHistory = $state(false);
  let runs = $derived([...cockpit.workflowRuns].sort(runOrder));
  let running = $derived(runs.filter((run) => run.status === 'running').length);
  let waiting = $derived(runs.filter((run) => needsAttention(run.status)).length);
  let workspaces = $derived(new Map(cockpit.workspaces.map((ws) => [ws.id, ws.name])));
  let projects = $derived([...new Set(runs.map((run) => run.workspace_id))]);
  let filtered = $derived.by(() => {
    const search = query.trim().toLowerCase();
    return runs.filter((run) => {
      if (project && run.workspace_id !== project) return false;
      if (filter === 'attention' ? !needsAttention(run.status) : filter && filter !== run.status) return false;
      return !search || [run.id, run.workflow_id, run.workflow_title, run.user_goal,
        workspaces.get(run.workspace_id)].some((text) => text?.toLowerCase().includes(search));
    });
  });

  // Pin the selection as other runs change status and move through the list.
  let selected = $derived(filtered.find((run) => run.id === cockpit.selectedRunId) ?? filtered[0]);
  $effect(() => {
    if (selected && cockpit.selectedRunId !== selected.id) cockpit.selectedRunId = selected.id;
    if (selected?.summary_only) void cockpit.loadWorkflowRun(selected.id);
  });

  onMount(() => { void cockpit.refreshWorkflowRuns(); });

  function resetFilters() {
    query = '';
    project = '';
    filter = '';
  }

  const date = new Intl.DateTimeFormat(undefined, {
    month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit'
  });
</script>

<section class="runs-console" aria-label="Workflow runs">
  <header class="flex h-11 shrink-0 items-stretch border-b border-[var(--border-strong)] bg-[var(--bg-surface)]">
    {#if cockpit.sidebarCollapsed}
      <button class="run-nav" aria-label="Open sidebar" onclick={() => (cockpit.sidebarCollapsed = false)}>
        <Icon name="panel-left" size={15} />
      </button>
    {/if}
    <h1 class="nasa-title flex min-w-0 items-center gap-2 px-4 text-[15px]">
      <Icon name="activity" size={17} />
      <span class="truncate">Workflow runs</span>
    </h1>
    <div class="ml-auto flex items-stretch">
      <div class="summary-counts mc-mono items-center gap-4 px-4 text-[11px] text-[var(--text-secondary)]">
        <span class="flex items-center gap-1.5">
          <span class="mc-lamp {running ? 'bg-[var(--accent-green)]' : 'bg-[var(--text-muted)]'}"></span>
          {running} running
        </span>
        <span class="flex items-center gap-1.5">
          <span class="mc-lamp {waiting ? 'bg-[var(--accent-amber)]' : 'bg-[var(--text-muted)]'}"></span>
          {waiting} {waiting === 1 ? 'needs' : 'need'} attention
        </span>
      </div>
      <LocalRuns onWorkflow={id => { resetFilters(); showHistory = false; cockpit.openWorkflowRuns(id); }} />
      <button class="run-nav history-toggle" onclick={() => (showHistory = !showHistory)} aria-expanded={showHistory}>
        <Icon name="layers" size={13} /> History
      </button>
      <button class="run-nav" title="Open workflow editor" aria-label="Open workflow editor" onclick={() => cockpit.openWorkflowEditor()}>
        <Icon name="edit" size={13} /><span class="editor-label">Editor</span>
      </button>
      <button class="run-nav" title="Refresh runs" aria-label="Refresh runs" disabled={cockpit.refreshingRuns}
        onclick={() => cockpit.refreshWorkflowRuns()}>
        <Icon name="refresh" class={cockpit.refreshingRuns ? 'animate-spin' : ''} size={14} />
      </button>
      <button class="run-nav" title="Back to chat" aria-label="Close workflow runs" onclick={() => (cockpit.activeView = 'chat')}>
        <Icon name="x" size={16} />
      </button>
    </div>
  </header>

  {#if cockpit.activeRunsError}
    <p role="alert" class="px-4 py-2 text-xs text-[var(--accent-amber-badge)]">
      Active list incomplete. Retrying… {cockpit.activeRunsError}
    </p>
  {/if}
  {#if cockpit.runsError}
    <p role="alert" class="border-b border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-4 py-2 text-xs text-[var(--accent-amber-badge)]">
      Could not refresh runs. {cockpit.runsError}
    </p>
  {/if}

  {#if runs.length}
    <div class="run-body flex min-h-0 flex-1" class:show-history={showHistory || !selected}>
      <aside class="history flex min-h-0 flex-col border-r border-[var(--border-strong)] bg-[var(--bg-sidebar)]" aria-label="Run history">
        <div class="space-y-2.5 border-b border-[var(--border-strong)] p-3">
          <div class="flex items-center justify-between">
            <h2 class="mc-label text-[var(--text-secondary)]">History · {filtered.length}</h2>
            {#if query || filter || project}
              <button class="text-xs text-[var(--text-secondary)] underline" onclick={resetFilters}>Clear filters</button>
            {/if}
          </div>
          <div class="search flex items-center gap-2 px-2">
            <Icon name="search" size={13} class="text-[var(--text-muted)]" />
            <input type="search" aria-label="Search runs" bind:value={query}
              class="min-w-0 flex-1 bg-transparent py-1.5 text-xs outline-none" />
          </div>
          <div class="grid grid-cols-2 gap-1.5">
            <div class="run-dropdown">
              <select class="run-select" aria-label="Filter runs by project" bind:value={project}
                title={project ? workspaces.get(project) ?? project : undefined}>
                <option value="">All projects</option>
                {#each projects as id}
                  <option value={id}>{workspaces.get(id) ?? id}</option>
                {/each}
              </select>
              <Icon name="chevron-down" />
            </div>
            <div class="run-dropdown">
              <select class="run-select" aria-label="Filter runs by status" bind:value={filter}>
                <option value="">All statuses</option>
                <option value="attention">Needs attention</option>
                {#each Object.entries(runLabels) as [key, label]}
                  <option value={key}>{label}</option>
                {/each}
              </select>
              <Icon name="chevron-down" />
            </div>
          </div>
        </div>
        <div class="min-h-0 overflow-y-auto">
          {#each filtered as run (run.id)}
            <button class="history-row" aria-current={run.id === selected?.id ? 'true' : undefined}
              onclick={() => { cockpit.selectedRunId = run.id; showHistory = false; }}>
              <span class="flex items-center justify-between gap-1.5">
                <span class="run-status" data-state={run.status}>{runLabels[run.status]}</span>
                <time datetime={run.created_at} class="text-[10.5px] text-[var(--text-muted)]">{date.format(new Date(run.created_at))}</time>
              </span>
              <strong class="mt-1 block truncate text-[13.5px] font-semibold">{run.workflow_title}</strong>
              <span class="block truncate text-xs text-[var(--text-secondary)]" title={run.user_goal}>{run.summary_only ? run.current_step_id ?? run.workflow_id : run.user_goal}</span>
              <span class="mc-mono mt-2 flex items-center gap-1.5 text-[10.5px] text-[var(--text-muted)]">
                <Icon name="folder" size={11} />
                <span class="truncate">{workspaces.get(run.workspace_id) ?? run.workspace_id}</span>
                <span class="ml-auto">#{run.id.slice(-6)}</span>
              </span>
            </button>
          {:else}
            <p class="p-4 text-sm text-[var(--text-secondary)]">No runs match these filters.</p>
          {/each}
          {#if cockpit.olderRunsCursor}
            <button class="run-control m-3" disabled={cockpit.refreshingRuns}
              onclick={() => cockpit.refreshWorkflowRuns(true)}>Load earlier runs</button>
          {/if}
        </div>
      </aside>
      <div class="detail nasa-grid-canvas min-w-0 flex-1">
        {#if selected}
          {#key selected.id}
            <RunDetail run={selected} workspace={workspaces.get(selected.workspace_id) ?? selected.workspace_id} />
          {/key}
        {:else}
          <div class="grid h-full place-items-center">
            <button class="run-control" onclick={resetFilters}>Show all runs</button>
          </div>
        {/if}
      </div>
    </div>
  {:else}
    <div class="nasa-grid-canvas grid flex-1 place-items-center p-6">
      <div class="max-w-sm text-center">
        <Icon name="activity" size={36} class="mx-auto text-[var(--text-muted)]" />
        <h2 class="nasa-title mt-4 text-lg">
          {cockpit.refreshingRuns ? 'Loading runs…' : cockpit.runsError ? 'History unavailable' : 'No workflow runs yet'}
        </h2>
        {#if !cockpit.refreshingRuns && !cockpit.runsError}
          <p class="mt-2 text-sm text-[var(--text-secondary)]">Run a workflow from the editor to see its progress, inspect output and review decisions here.</p>
          <button class="run-control primary mt-5" onclick={() => cockpit.openWorkflowEditor()}>Open workflows</button>
        {/if}
      </div>
    </div>
  {/if}
</section>

<style>
  .runs-console { display: flex; flex: 1; flex-direction: column; min-height: 0; container-type: inline-size; }
  .summary-counts { display: flex; }
  .run-nav {
    display: flex; align-items: center; gap: 6px; padding: 0 13px;
    border-left: 1px solid var(--line); color: var(--text-secondary); font-size: 12px;
  }
  .run-nav:hover, .history-row:hover { background: var(--bg-hover); color: var(--text-primary); }
  .history-toggle { display: none; }
  .history { width: clamp(272px, 25%, 308px); }
  .history-row {
    width: 100%; padding: 12px 13px; text-align: left;
    border-bottom: 1px solid var(--line); border-left: 2px solid transparent;
  }
  .history-row[aria-current] { background: var(--bg-active); border-left-color: var(--active-rail); }
  .search { background: var(--bg-input); border: 1px solid var(--border-strong); }
  .search:focus-within { border-color: var(--border-focus); }
  .detail { height: 100%; container-type: inline-size; }
  @container (max-width: 985px) { .summary-counts { display:none; } }
  @container (max-width: 760px) {
    .history-toggle { display: flex; }
    .summary-counts, .history, .show-history .detail { display: none; }
    .show-history .history { display: flex; width: 100%; }
  }
  @container (max-width: 440px) {
    .editor-label { display: none; }
    .run-nav { padding: 0 9px; }
  }
</style>
