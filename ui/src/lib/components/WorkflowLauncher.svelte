<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';

  let {
    initialGoal = '',
    onStarted
  }: {
    initialGoal?: string;
    onStarted?: () => void;
  } = $props();

  let activeTab = $state<'workflows' | 'skills'>('workflows');
  let selectedId = $state(cockpit.preselectedWorkflowId || '');
  let goalText = $state('');
  let skillSearch = $state('');
  let starting = $state(false);

  onMount(() => {
    void cockpit.refreshWorkflowsAndSkills();
  });

  $effect(() => {
    if (cockpit.workflows.length > 0 && !cockpit.workflows.some((w) => w.id === selectedId)) {
      selectedId = cockpit.workflows[0].id;
    }
  });

  $effect(() => {
    if (initialGoal.trim() && !goalText.trim()) {
      goalText = initialGoal;
    }
  });

  let selectedWorkflow = $derived(
    cockpit.workflows.find((w) => w.id === selectedId) ?? cockpit.workflows[0] ?? null
  );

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
    if (starting || !selectedWorkflow || !goalText.trim()) return;
    starting = true;
    try {
      const ok = await cockpit.startWorkflow(selectedWorkflow.id, goalText);
      if (ok) {
        onStarted?.();
      }
    } finally {
      starting = false;
    }
  }
</script>

<div
  class="absolute bottom-full left-0 z-30 mb-2 w-[430px] max-w-[92vw] overflow-hidden rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Workflows and Skills"
>
  <!-- Top metadata bar with tabs -->
  <div class="flex items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-surface)]">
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
          <FigurePlate fig="FIG. 00" title="NO SIGNAL" code="CKPT-001/W" />
          <p class="mc-mono mt-2 text-[10.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
            NO WORKFLOWS · ~/.config/cockpit/workflows/
          </p>
        </div>
      {:else}
        <form onsubmit={handleStart} class="space-y-3">
          <div class="max-h-[190px] divide-y divide-[var(--line-muted)] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)]">
            {#each cockpit.workflows as wf (wf.id)}
              {@const active = wf.id === selectedId}
              <button
                type="button"
                class="w-full border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {active
                  ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                  : 'border-l-transparent bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]'}"
                onclick={() => (selectedId = wf.id)}
              >
                <div class="flex items-center justify-between gap-2">
                  <span class="nasa-title text-[13px] text-[var(--text-primary)]">{wf.title}</span>
                  <span class="mc-mono shrink-0 text-[10px] uppercase text-[var(--text-muted)]">
                    {wf.step_count}S · {wf.gate_count}G
                  </span>
                </div>
                {#if wf.description}
                  <p class="mt-0.5 text-[11.5px] leading-snug text-[var(--text-secondary)]">
                    {wf.description}
                  </p>
                {/if}
              </button>
            {/each}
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
              placeholder="GOAL / WORK ITEM…"
              class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:font-mono placeholder:text-[11px] placeholder:text-[var(--text-muted)]"
            ></textarea>
          </div>

          <div class="flex items-center justify-between gap-2 border-t border-[var(--line)] pt-2.5">
            <span class="mc-mono truncate text-[10px] uppercase tracking-[0.04em] text-[var(--text-muted)]">
              {cockpit.activeProvider.name} · {cockpit.activeModel.display_name}
            </span>
            <button
              type="submit"
              disabled={starting || !goalText.trim()}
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
            placeholder="FILTER SKILLS…"
            aria-label="Filter discovered skills"
            class="mc-well-input mc-mono w-full bg-transparent text-[11px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
          />
        </div>

        <div class="max-h-[250px] divide-y divide-[var(--line-muted)] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)]">
          {#if filteredSkills.length === 0}
            <div class="mc-mono bg-[var(--bg-surface)] px-3 py-5 text-center text-[10.5px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
              FIG. 00 — NO SIGNAL · NO SKILLS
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
