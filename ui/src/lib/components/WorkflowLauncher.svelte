<script lang="ts">
  import { untrack } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { filterWorkflows, findWorkflow } from '$lib/utils/workflows';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import WorkflowPreview from './workflows/WorkflowPreview.svelte';
  import WorkflowSearch from './workflows/WorkflowSearch.svelte';

  let { initialGoal = '' }: { initialGoal?: string } = $props();

  let activeTab = $state<'workflows' | 'skills'>('workflows');
  const workspaceId = cockpit.launchTarget?.workspaceId ?? cockpit.activeWorkspace?.id;
  let selectedId = $state(cockpit.launchTarget?.id ?? cockpit.workflows[0]?.id);
  let selectedScope = $state(cockpit.launchTarget?.scope ?? cockpit.workflows[0]?.scope ?? 'global');
  let lockProvider = $state(false);
  let goalText = $state(untrack(() => initialGoal));
  let payloadText = $state('');
  let workflowQuery = $state('');
  let skillSearch = $state('');
  let starting = $state(false);

  let filteredWorkflows = $derived(filterWorkflows(cockpit.workflows, workflowQuery));
  // Filtering never selects a different workflow or starts one hidden by the search.
  let selectedWorkflow = $derived(
    workspaceId && cockpit.activeWorkspace?.id === workspaceId
      ? findWorkflow(filteredWorkflows, selectedId, selectedScope, workspaceId)
      : null
  );

  let needsProvider = $derived(selectedWorkflow?.steps?.some((s) => s.kind === 'skill') ?? true);
  let payload = $derived.by(() => {
    if (!selectedWorkflow?.trigger_input_step) return undefined;
    try {
      return JSON.parse(payloadText) as unknown;
    } catch {
      return null;
    }
  });

  let filteredSkills = $derived.by(() => {
    const q = skillSearch.trim().toLowerCase();
    if (!q) return cockpit.skills;
    return cockpit.skills.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.source.toLowerCase().includes(q)
    );
  });

  async function handleStart(e: SubmitEvent) {
    e.preventDefault();
    if (starting || !workspaceId || !selectedWorkflow || !goalText.trim() || payload === null) return;
    starting = true;
    try {
      await cockpit.startWorkflow(selectedWorkflow.id, goalText, {
        scope: selectedScope, workspaceId, payload,
        lockProvider: needsProvider && !selectedWorkflow.plan_approval && lockProvider
      });
    } finally {
      starting = false;
    }
  }
</script>

<div
  class="absolute bottom-full right-0 z-30 mb-2 max-h-[min(80vh,calc(100vh-135px))] w-[430px] max-w-full scroll-py-14 overflow-y-auto rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Workflows and Skills"
>
  <!-- Top metadata bar with tabs -->
  <div class="sticky top-0 z-10 flex items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-surface)]">
    <div class="flex items-stretch divide-x divide-[var(--line)]" role="tablist">
      <button
        type="button"
        role="tab"
        aria-selected={activeTab === 'workflows'}
        class="mc-label flex items-center gap-1.5 border-b-2 px-3 py-2 text-[10px] transition-colors duration-100 ease-out {activeTab === 'workflows'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-elevated)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (activeTab = 'workflows')}
      >
        <Icon name="layers" size={11} />
        <span>WORKFLOWS</span>
        <span class="text-[var(--text-muted)]">· {cockpit.workflows.length}</span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={activeTab === 'skills'}
        class="mc-label flex items-center gap-1.5 border-b-2 px-3 py-2 text-[10px] transition-colors duration-100 ease-out {activeTab === 'skills'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-elevated)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (activeTab = 'skills')}
      >
        <Icon name="sparkles" size={11} />
        <span>SKILLS</span>
        <span class="text-[var(--text-muted)]">· {cockpit.skills.length}</span>
      </button>
    </div>

    <div class="flex items-stretch border-l border-[var(--line)] divide-x divide-[var(--line)]">
      <button
        type="button"
        class="flex items-center px-2.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Reload workflows and skills"
        aria-label="Reload workflows and skills"
        onclick={() => cockpit.refreshWorkflowsAndSkills()}
      >
        <Icon name="refresh" size={12} />
      </button>
      <button
        type="button"
        class="flex items-center px-2.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        aria-label="Close workflow launcher"
        onclick={() => (cockpit.workflowPickerOpen = false)}
      >
        <Icon name="x" size={13} />
      </button>
    </div>
  </div>

  <div class="p-3.5">
    {#if activeTab === 'workflows'}
      {#if cockpit.workflows.length === 0}
        <div
          class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-3"
        >
          <FigurePlate title="Workflows" />
          <p class="mt-2 text-[12px] text-[var(--text-muted)]">
            No workflows
          </p>
          <button
            type="button"
            class="mc-label mt-3 flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3 py-1.5 text-[10px] text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
            onclick={() => cockpit.openWorkflowEditor()}
          >
            <Icon name="plus" size={11} />
            <span>OPEN WORKFLOW EDITOR</span>
          </button>
        </div>
      {:else}
        <WorkflowSearch bind:query={workflowQuery} />
        <form onsubmit={handleStart} class="mt-2 space-y-3">
          <div class="max-h-[164px] divide-y divide-[var(--line-muted)] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)]">
            {#each filteredWorkflows as wf (wf.id)}
              {@const active = wf === selectedWorkflow}
              <div
                class="group flex items-stretch border-l-2 transition-colors duration-100 ease-out {active
                  ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                  : 'border-l-transparent bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]'}"
              >
                <button
                  type="button"
                  aria-pressed={active}
                  class="min-w-0 flex-1 px-3 py-2 text-left"
                  onclick={() => {
                    if (selectedId !== wf.id || selectedScope !== (wf.scope ?? 'global')) payloadText = '';
                    selectedId = wf.id;
                    selectedScope = wf.scope ?? 'global';
                  }}
                >
                  <div class="flex items-center justify-between gap-2">
                    <span class="nasa-title truncate text-[13px] text-[var(--text-primary)]">{wf.title}</span>
                    <span class="mc-mono shrink-0 text-[10.5px] text-[var(--text-muted)]">
                      {wf.step_count} {wf.step_count === 1 ? 'step' : 'steps'} · {wf.gate_count} {wf.gate_count === 1 ? 'gate' : 'gates'}
                    </span>
                  </div>
                  {#if wf.description}
                    <p class="mt-0.5 line-clamp-1 text-[11.5px] leading-snug text-[var(--text-secondary)]">
                      {wf.description}
                    </p>
                  {/if}
                </button>
                <button
                  type="button"
                  class="flex shrink-0 items-center border-l border-[var(--line-muted)] px-2 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                  title="Edit workflow"
                  aria-label="Edit {wf.title}"
                  onclick={() =>
                    cockpit.openWorkflowEditor(
                      wf.id,
                      wf.scope === 'workspace' ? 'workspace' : 'global',
                      wf.workspace_id ?? null
                    )}
                >
                  <Icon name="edit" size={12} />
                </button>
              </div>
            {:else}
              <p class="p-3 text-xs text-[var(--text-secondary)]">No matching workflows.</p>
            {/each}
          </div>

          <div class="space-y-1.5">
            <p class="text-[12px] text-[var(--text-secondary)] [overflow-wrap:anywhere]" role="status">
              <strong>{cockpit.activeWorkspace?.name}</strong> ·
              {#if selectedWorkflow}
                {selectedWorkflow.title} ({selectedScope})
              {:else if workflowQuery.trim()}
                Choose a workflow or clear the search.
              {:else}
                Workflow unavailable for this project
              {/if}
            </p>
            {#if selectedWorkflow?.steps?.length}
              <WorkflowPreview steps={selectedWorkflow.steps} />
            {/if}
          </div>

          <div>
            <label
              for="workflow-goal-input"
              class="mc-label mb-1 block text-[var(--text-secondary)]"
            >
              TASK GOAL
            </label>
            <!-- svelte-ignore a11y_autofocus -->
            <textarea
              id="workflow-goal-input"
              autofocus
              bind:value={goalText}
              rows="2"
              aria-label="GOAL / WORK ITEM"
              class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            ></textarea>
          </div>

          {#if selectedWorkflow?.trigger_input_step}
            <div>
              <label for="workflow-payload" class="mc-label mb-1 block text-[var(--text-secondary)]">
                TRIGGER.JSON · REQUIRED BY {selectedWorkflow.trigger_input_step}
              </label>
              <textarea
                id="workflow-payload"
                bind:value={payloadText}
                rows="3"
                required
                aria-invalid={Boolean(payloadText.trim() && payload === null)}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-2 text-xs"
              ></textarea>
              {#if payloadText.trim() && payload === null}
                <p class="text-xs text-[var(--accent-red)]" role="alert">Enter valid JSON other than null.</p>
              {/if}
            </div>
          {/if}

          {#if selectedWorkflow?.native_workflow_providers?.length}
            <p class="text-[12px] text-[var(--text-secondary)]">
              This workspace trusts {selectedWorkflow.native_workflow_providers.join(', ')} to use native permissions.
              These providers may lack file, Git, shell or network restrictions.
            </p>
          {/if}

          {#if selectedWorkflow?.plan_approval}
            <p class="flex items-start gap-2 text-[12px] text-[var(--text-secondary)]">
              <Icon name="shield" size={14} class="mt-0.5" />
              The selected planner drafts a plan in read-only mode. Review and edit it before approving changes.
            </p>
          {:else if selectedWorkflow && needsProvider}
            <label class="flex items-center gap-2 text-[12px] text-[var(--text-secondary)]">
              <input type="checkbox" bind:checked={lockProvider} />
              Use {cockpit.activeProvider?.name ?? 'the current provider'} for all skills
            </label>
          {/if}
          <div class="sticky bottom-0 -mx-3.5 -mb-3.5 flex items-center justify-between gap-2 border-t border-[var(--line)] bg-[var(--bg-elevated)] px-3.5 py-2.5">
            <button
              type="button"
              class="mc-mono flex shrink-0 items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-1 text-[10px] uppercase text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              onclick={() =>
                cockpit.openWorkflowEditor(
                  selectedWorkflow?.id,
                  selectedWorkflow?.scope === 'workspace' ? 'workspace' : 'global',
                  selectedWorkflow?.workspace_id ?? null
                )}
            >
              <Icon name="edit" size={10} />
              <span>EDITOR</span>
            </button>
            <button
              type="submit"
              disabled={starting || !selectedWorkflow || !goalText.trim() || payload === null}
              class="mc-label flex shrink-0 items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3 py-1.5 text-[10px] text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-45"
            >
              <Icon name="zap" size={11} />
              <span>{starting ? 'STARTING…' : 'START CHAIN'}</span>
            </button>
          </div>
        </form>
      {/if}
    {:else}
      <div class="space-y-2.5">
        <div
          class="flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 focus-within:border-[var(--border-focus)]"
        >
          <Icon name="search" size={12} class="text-[var(--text-muted)]" />
          <input
            type="text"
            bind:value={skillSearch}
            aria-label="Filter discovered skills"
            class="mc-well-input w-full bg-transparent text-[12.5px] text-[var(--text-primary)] outline-none"
          />
        </div>

        <div class="max-h-[250px] divide-y divide-[var(--line-muted)] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)]">
          {#if filteredSkills.length === 0}
            <div class="bg-[var(--bg-surface)] px-3 py-5 text-center text-[12px] text-[var(--text-muted)]">
              No matching skills
            </div>
          {:else}
            {#each filteredSkills as skill (skill.name)}
              <div class="bg-[var(--bg-surface)] px-3 py-2" title={skill.path}>
                <div class="flex items-center justify-between gap-2">
                  <span class="mc-mono text-[11.5px] font-semibold text-[var(--text-primary)]">
                    {skill.name}
                  </span>
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-muted)]"
                  >
                    {skill.source}
                  </span>
                </div>
                {#if skill.description}
                  <p class="mt-0.5 line-clamp-2 text-[11.5px] leading-snug text-[var(--text-secondary)]">
                    {skill.description}
                  </p>
                {/if}
              </div>
            {/each}
          {/if}
        </div>

        <div class="flex items-center justify-between border-t border-[var(--line)] pt-2">
          <span class="mc-mono text-[10px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
            {cockpit.skillDirs.length} {cockpit.skillDirs.length === 1 ? 'DIR' : 'DIRS'}
          </span>
          <button
            type="button"
            class="mc-label flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-1 text-[10px] text-[var(--accent-paper)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper-border)] hover:bg-[var(--bg-hover)]"
            onclick={() => {
              cockpit.workflowPickerOpen = false;
              cockpit.settingsOpen = true;
            }}
          >
            <Icon name="settings" size={11} />
            <span>SKILL DIRS</span>
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>
