<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from './Icon.svelte';

  let {
    initialGoal = '',
    onStarted
  }: {
    initialGoal?: string;
    onStarted?: () => void;
  } = $props();

  let selectedId = $state(cockpit.preselectedWorkflowId || 'feature-delivery');
  let goalText = $state('');
  let checkCommand = $state('');
  let starting = $state(false);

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
    cockpit.workflows.find((w) => w.id === selectedId) ?? cockpit.workflows[0]
  );

  async function handleStart(e: SubmitEvent) {
    e.preventDefault();
    if (starting || !selectedWorkflow || !goalText.trim()) return;
    starting = true;
    try {
      const ok = await cockpit.startWorkflow(selectedWorkflow.id, goalText, checkCommand);
      if (ok) {
        onStarted?.();
      }
    } finally {
      starting = false;
    }
  }
</script>

<div
  class="absolute bottom-full left-0 z-30 mb-2 w-[380px] max-w-[92vw] overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-3.5"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Start Supervised Workflow"
>
  <div class="mb-2.5 flex items-center justify-between">
    <div class="flex items-center gap-1.5">
      <Icon name="layers" size={14} class="text-[var(--accent-blue)]" />
      <span class="text-xs font-semibold text-[var(--text-primary)]">
        Supervised Skill Chain
      </span>
    </div>
    <button
      type="button"
      class="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
      aria-label="Close workflow launcher"
      onclick={() => (cockpit.workflowPickerOpen = false)}
    >
      <Icon name="x" size={13} />
    </button>
  </div>

  <form onsubmit={handleStart} class="space-y-3">
    <!-- Preset selector -->
    <div class="space-y-1.5">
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
            <span class="font-mono-code text-[0.65rem] text-[var(--text-muted)]">
              {wf.step_count} steps · {wf.gate_count} gates
            </span>
          </div>
          <p class="mt-0.5 text-[0.68rem] leading-snug text-[var(--text-secondary)]">
            {wf.description}
          </p>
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
        placeholder="What should this pipeline plan, implement, and verify?"
        class="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)]"
      ></textarea>
    </div>

    {#if selectedWorkflow?.has_auto_check}
      <div>
        <label
          for="workflow-check-cmd"
          class="mb-1 block text-[0.68rem] font-medium text-[var(--text-secondary)]"
        >
          Verification command <span class="text-[var(--text-muted)]">(optional — auto-detects Cargo / npm / pytest)</span>
        </label>
        <input
          id="workflow-check-cmd"
          type="text"
          bind:value={checkCommand}
          placeholder="auto (e.g. cargo test)"
          class="font-mono-code w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[0.72rem] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)]"
        />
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
</div>
