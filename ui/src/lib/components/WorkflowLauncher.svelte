<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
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
  let checkOverrides = $state<Record<string, string>>({});
  let skippedChecks = $state<Record<string, boolean>>({});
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

  let checkSteps = $derived(
    selectedWorkflow ? selectedWorkflow.steps.filter((s) => s.kind === 'check') : []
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
      const activeOverrides: Record<string, string> = {};
      const activeSkips: string[] = [];
      for (const step of checkSteps) {
        if (skippedChecks[step.id]) {
          activeSkips.push(step.id);
        } else if (checkOverrides[step.id]?.trim()) {
          activeOverrides[step.id] = checkOverrides[step.id].trim();
        }
      }
      const ok = await cockpit.startWorkflow(
        selectedWorkflow.id,
        goalText,
        activeOverrides,
        activeSkips
      );
      if (ok) {
        onStarted?.();
      }
    } finally {
      starting = false;
    }
  }
</script>

<div
  class="absolute bottom-full left-0 z-30 mb-2 w-[420px] max-w-[92vw] overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-3.5"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Workflows and Skills"
>
  <div class="mb-2.5 flex items-center justify-between gap-2">
    <div
      class="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[0.7rem] font-medium"
      role="tablist"
    >
      <button
        type="button"
        role="tab"
        aria-selected={activeTab === 'workflows'}
        class="flex items-center gap-1 rounded-md px-2.5 py-1 transition {activeTab === 'workflows'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (activeTab = 'workflows')}
      >
        <Icon name="layers" size={12} />
        <span>Workflows</span>
        <span class="tabular-nums text-[0.64rem] text-[var(--text-muted)]">
          {cockpit.workflows.length}
        </span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={activeTab === 'skills'}
        class="flex items-center gap-1 rounded-md px-2.5 py-1 transition {activeTab === 'skills'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (activeTab = 'skills')}
      >
        <Icon name="sparkles" size={12} />
        <span>Skills</span>
        <span class="tabular-nums text-[0.64rem] text-[var(--text-muted)]">
          {cockpit.skills.length}
        </span>
      </button>
    </div>

    <div class="flex items-center gap-1">
      <button
        type="button"
        class="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Reload workflows and skills"
        aria-label="Reload workflows and skills"
        onclick={() => cockpit.refreshWorkflowsAndSkills()}
      >
        <Icon name="refresh" size={12} />
      </button>
      <button
        type="button"
        class="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        aria-label="Close workflow launcher"
        onclick={() => (cockpit.workflowPickerOpen = false)}
      >
        <Icon name="x" size={13} />
      </button>
    </div>
  </div>

  {#if activeTab === 'workflows'}
    {#if cockpit.workflows.length === 0}
      <div class="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4 text-center text-xs">
        <p class="font-medium text-[var(--text-primary)]">No workflows found</p>
        <p class="mt-1 text-[0.7rem] leading-relaxed text-[var(--text-secondary)]">
          Add <code class="font-mono-code">*.toml</code> workflow definitions in
          <code class="font-mono-code">~/.config/cockpit/workflows/</code> referencing any of your
          {cockpit.skills.length} discovered skills.
        </p>
      </div>
    {:else}
      <form onsubmit={handleStart} class="space-y-3">
        <!-- Workflow selector -->
        <div class="max-h-[190px] space-y-1.5 overflow-y-auto pr-0.5">
          {#each cockpit.workflows as wf (wf.id)}
            {@const active = wf.id === selectedId}
            <button
              type="button"
              class="w-full rounded-xl border p-2.5 text-left transition {active
                ? 'border-[var(--accent-blue)] bg-[var(--accent-blue-soft)]'
                : 'border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]'}"
              onclick={() => (selectedId = wf.id)}
            >
              <div class="flex items-center justify-between gap-2">
                <span class="text-xs font-semibold text-[var(--text-primary)]">{wf.title}</span>
                <span class="font-mono-code shrink-0 text-[0.65rem] text-[var(--text-muted)]">
                  {wf.step_count} steps · {wf.gate_count} gates
                </span>
              </div>
              {#if wf.description}
                <p class="mt-0.5 text-[0.68rem] leading-snug text-[var(--text-secondary)]">
                  {wf.description}
                </p>
              {/if}
            </button>
          {/each}
        </div>

        <!-- Task goal -->
        <div>
          <label
            for="workflow-goal-input"
            class="mb-1 block text-[0.68rem] font-medium text-[var(--text-secondary)]"
          >
            Task goal
          </label>
          <!-- svelte-ignore a11y_autofocus -->
          <textarea
            id="workflow-goal-input"
            autofocus
            bind:value={goalText}
            rows="2"
            placeholder="Describe the task, work item, or PR for this chain…"
            class="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)]"
          ></textarea>
        </div>

        {#if checkSteps.length > 0}
          <div class="space-y-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5">
            <div class="flex items-center justify-between">
              <span class="text-[0.68rem] font-semibold text-[var(--text-secondary)]">
                Per-step verification
              </span>
              <span class="text-[0.64rem] text-[var(--text-muted)]">
                Leave blank for default / auto
              </span>
            </div>

            {#each checkSteps as step (step.id)}
              {@const isSkipped = Boolean(skippedChecks[step.id])}
              <div class="space-y-1">
                <div class="flex items-center justify-between gap-2">
                  <label
                    for="workflow-check-{step.id}"
                    class="truncate text-[0.68rem] font-medium text-[var(--text-primary)]"
                  >
                    {step.title}
                  </label>
                  <label class="flex shrink-0 cursor-pointer items-center gap-1 text-[0.66rem] text-[var(--text-muted)] hover:text-[var(--text-primary)]">
                    <input
                      type="checkbox"
                      checked={isSkipped}
                      onchange={(e) => {
                        skippedChecks = {
                          ...skippedChecks,
                          [step.id]: (e.currentTarget as HTMLInputElement).checked
                        };
                      }}
                      class="h-3 w-3 rounded accent-[var(--accent-blue)]"
                    />
                    <span>Skip</span>
                  </label>
                </div>
                <input
                  id="workflow-check-{step.id}"
                  type="text"
                  disabled={isSkipped}
                  value={checkOverrides[step.id] ?? ''}
                  oninput={(e) => {
                    checkOverrides = {
                      ...checkOverrides,
                      [step.id]: (e.currentTarget as HTMLInputElement).value
                    };
                  }}
                  placeholder={step.default_command === 'auto'
                    ? 'auto (Cargo / npm / pytest / Go / .NET)'
                    : (step.default_command ?? 'auto')}
                  class="font-mono-code w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1 text-[0.7rem] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)] disabled:opacity-45"
                />
              </div>
            {/each}
          </div>
        {/if}

        <div class="flex items-center justify-between gap-2 pt-1">
          <span class="font-mono-code truncate text-[0.66rem] text-[var(--text-muted)]">
            {cockpit.activeProvider.name} · {cockpit.activeModel.display_name}
          </span>
          <button
            type="submit"
            disabled={starting || !goalText.trim()}
            class="flex shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent-blue)] px-3 py-1.5 text-xs font-semibold text-white transition hover:opacity-90 disabled:opacity-50"
          >
            <Icon name="zap" size={12} />
            <span>{starting ? 'Starting…' : 'Start Pipeline'}</span>
          </button>
        </div>
      </form>
    {/if}
  {:else}
    <div class="space-y-2.5">
      <div class="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5">
        <Icon name="search" size={12} class="text-[var(--text-muted)]" />
        <input
          type="text"
          bind:value={skillSearch}
          placeholder="Filter discovered skills…"
          aria-label="Filter discovered skills"
          class="w-full bg-transparent text-xs text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
        />
      </div>

      <div class="max-h-[260px] space-y-1.5 overflow-y-auto pr-0.5">
        {#if filteredSkills.length === 0}
          <div class="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4 text-center text-xs text-[var(--text-muted)]">
            No matching skills found.
          </div>
        {:else}
          {#each filteredSkills as skill (skill.name)}
            <div
              class="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5"
              title={skill.path}
            >
              <div class="flex items-center justify-between gap-2">
                <span class="font-mono-code text-xs font-semibold text-[var(--text-primary)]">
                  {skill.name}
                </span>
                <span class="rounded bg-[var(--bg-hover)] px-1.5 py-[1px] text-[0.62rem] capitalize text-[var(--text-muted)]">
                  {skill.source}
                </span>
              </div>
              {#if skill.description}
                <p class="mt-0.5 line-clamp-2 text-[0.68rem] leading-snug text-[var(--text-secondary)]">
                  {skill.description}
                </p>
              {/if}
            </div>
          {/each}
        {/if}
      </div>

      <div class="flex items-center justify-between border-t border-[var(--border-subtle)] pt-2">
        <span class="text-[0.66rem] text-[var(--text-muted)]">
          {cockpit.skillDirs.length} configured {cockpit.skillDirs.length === 1 ? 'folder' : 'folders'}
        </span>
        <button
          type="button"
          class="flex items-center gap-1 rounded-md px-2 py-1 text-[0.7rem] font-medium text-[var(--accent-blue)] hover:bg-[var(--bg-hover)]"
          onclick={() => {
            cockpit.workflowPickerOpen = false;
            cockpit.settingsOpen = true;
          }}
        >
          <Icon name="settings" size={12} />
          <span>Manage skill folders</span>
        </button>
      </div>
    </div>
  {/if}
</div>
