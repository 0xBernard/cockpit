<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import DecisionGateCard from './DecisionGateCard.svelte';
  import Icon from './Icon.svelte';
  import MessageItem from './MessageItem.svelte';

  let scroller = $state<HTMLDivElement | null>(null);
  let stickToBottom = $state(true);

  let messages = $derived(cockpit.activeSession.messages);
  let activeRun = $derived(cockpit.activeWorkflowRun);
  let awaitingGate = $derived(cockpit.activeAwaitingGate);

  let parsedDefSteps = $derived.by(() => {
    if (!activeRun) return [];
    try {
      const parsed = JSON.parse(activeRun.definition_json) as {
        steps?: Array<{ id: string; title: string; kind: string; skill?: string | null }>;
      };
      return parsed.steps ?? [];
    } catch {
      return [];
    }
  });

  let currentActiveSkill = $derived.by(() => {
    if (!activeRun) return null;
    if (
      activeRun.status !== 'running' &&
      activeRun.status !== 'awaiting_decision' &&
      activeRun.status !== 'interrupted' &&
      activeRun.status !== 'unknown'
    ) {
      return null;
    }
    const step = parsedDefSteps[activeRun.current_step_idx];
    const name = step?.skill?.trim();
    return name ? name : null;
  });

  let lastContentLen = $derived(
    messages.length > 0
      ? messages[messages.length - 1].content_md.length +
          (messages[messages.length - 1].reasoning_md?.length ?? 0) +
          messages[messages.length - 1].tool_invocations.length
      : 0
  );

  $effect(() => {
    void cockpit.activeSessionId;
    void messages.length;
    void lastContentLen;
    void awaitingGate?.id;

    if (stickToBottom && scroller) {
      queueMicrotask(() => {
        if (scroller) scroller.scrollTop = scroller.scrollHeight;
      });
    }
  });

  function handleScroll() {
    if (!scroller) return;
    const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    stickToBottom = distance < 72;
  }

  function jumpToLatest() {
    stickToBottom = true;
    if (scroller) {
      scroller.scrollTo({ top: scroller.scrollHeight, behavior: 'smooth' });
    }
  }
</script>

<section
  class="relative flex min-h-0 flex-1 flex-col"
  aria-label="Message stream"
>
  {#if activeRun}
    <div
      class="shrink-0 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)]/85 px-4 py-2 sm:px-7"
      role="region"
      aria-label="Workflow status"
    >
      <div class="mx-auto flex w-full max-w-[780px] flex-wrap items-center justify-between gap-2">
        <div class="flex min-w-0 flex-wrap items-center gap-2">
          <span
            class="font-mono-code inline-flex items-center gap-1.5 rounded-[2px] border px-2 py-0.5 text-[10.5px] font-semibold uppercase tracking-[0.06em] {activeRun.status ===
            'awaiting_decision'
              ? 'border-[var(--accent-amber)]/45 bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'
              : activeRun.status === 'running'
                ? 'border-[var(--accent-blue)]/45 bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]'
                : activeRun.status === 'completed'
                  ? 'border-[var(--accent-green)]/45 bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                  : activeRun.status === 'unknown'
                    ? 'border-[var(--accent-red)]/50 bg-[var(--accent-red-soft)] text-[var(--accent-red)]'
                    : activeRun.status === 'interrupted'
                      ? 'border-[var(--accent-amber)]/45 bg-[var(--bg-elevated)] text-[var(--accent-amber)]'
                      : 'border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-muted)]'}"
          >
            <Icon
              name={activeRun.status === 'awaiting_decision'
                ? 'shield'
                : activeRun.status === 'completed'
                  ? 'check'
                  : activeRun.status === 'interrupted' || activeRun.status === 'unknown'
                    ? 'alert'
                    : 'layers'}
              size={11}
            />
            <span>{activeRun.workflow_title}</span>
            <span class="opacity-60">·</span>
            <span>{activeRun.status.replace('_', ' ')}</span>
          </span>

          {#if currentActiveSkill}
            <span
              class="font-mono-code inline-flex items-center gap-1 rounded-[2px] border border-[var(--accent-blue)]/35 bg-[var(--accent-blue-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent-blue)]"
              title="Active workflow skill"
            >
              <Icon name="terminal" size={10} />
              <span>skill: {currentActiveSkill}</span>
            </span>
          {/if}

          {#if parsedDefSteps.length > 0}
            <div class="hidden flex-wrap items-center gap-1 md:flex">
              {#each parsedDefSteps as defStep, idx (defStep.id)}
                {@const isCurrent =
                  (activeRun.status === 'running' ||
                    activeRun.status === 'awaiting_decision' ||
                    activeRun.status === 'interrupted' ||
                    activeRun.status === 'unknown') &&
                  activeRun.current_step_idx === idx}
                {@const isDone =
                  activeRun.status === 'completed' || idx < activeRun.current_step_idx}
                <span
                  class="font-mono-code tabular-nums rounded-[2px] border px-1.5 py-0.5 text-[10px] {isCurrent
                    ? activeRun.status === 'unknown'
                      ? 'border-[var(--accent-red)]/50 bg-[var(--accent-red-soft)] font-semibold text-[var(--accent-red)]'
                      : 'border-[var(--border-strong)] bg-[var(--bg-elevated)] font-semibold text-[var(--text-primary)]'
                    : isDone
                      ? 'border-transparent text-[var(--accent-green)]'
                      : 'border-transparent text-[var(--text-muted)]'}"
                  title={defStep.skill ? `Skill: ${defStep.skill}` : defStep.title}
                >
                  {String(idx + 1).padStart(2, '0')} {defStep.title}
                </span>
              {/each}
            </div>
          {/if}
        </div>

        <div class="flex shrink-0 items-center gap-1.5">
          {#if activeRun.status === 'unknown'}
            <button
              type="button"
              class="font-mono-code flex items-center gap-1 rounded-[2px] border border-[var(--accent-amber)]/50 bg-[var(--accent-amber-soft)] px-2.5 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-amber)] transition-colors duration-100 ease-out hover:border-[var(--accent-amber)]"
              onclick={() => cockpit.resumeWorkflow(activeRun.id, true)}
            >
              <Icon name="refresh" size={11} />
              <span>CONFIRM RESUME</span>
            </button>
            <button
              type="button"
              class="font-mono-code rounded-[2px] border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--accent-red)]/50 hover:text-[var(--accent-red)]"
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {:else if activeRun.status === 'interrupted'}
            <button
              type="button"
              class="font-mono-code flex items-center gap-1 rounded-[2px] bg-[var(--accent-blue)] px-2.5 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--text-inverse)] transition-opacity duration-100 ease-out hover:opacity-90"
              onclick={() => cockpit.resumeWorkflow(activeRun.id)}
            >
              <Icon name="refresh" size={11} />
              <span>RESUME</span>
            </button>
            <button
              type="button"
              class="font-mono-code rounded-[2px] border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--accent-red)]/50 hover:text-[var(--accent-red)]"
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {:else if activeRun.status === 'running' || activeRun.status === 'awaiting_decision'}
            <button
              type="button"
              class="font-mono-code rounded-[2px] border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--accent-red)]/50 hover:text-[var(--accent-red)]"
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {/if}
        </div>
      </div>
    </div>
  {/if}

  <div
    bind:this={scroller}
    onscroll={handleScroll}
    class="flex-1 overflow-y-auto px-4 py-5 sm:px-7"
  >
    {#if messages.length === 0 && !awaitingGate}
      <div class="flex h-full items-center justify-center">
        <div class="flex flex-col items-center gap-3 text-center">
          <div class="inline-flex items-center gap-2 text-sm font-medium text-[var(--text-secondary)]">
            <span class="h-2 w-2 rounded-full prov-dot-{cockpit.activeProvider.accent}"></span>
            <span>{cockpit.activeModel.display_name}</span>
          </div>
          {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
            <p class="text-[0.78rem] text-[var(--text-secondary)]">
              {cockpit.activeWorkspace.name}
            </p>
          {/if}
          <p class="text-[0.68rem] text-[var(--text-muted)]">
            Ctrl K — commands · @ — files (Work) · Ctrl N — new chat
          </p>
          <div class="flex flex-wrap items-center justify-center gap-2">
            {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
              <button
                type="button"
                class="inline-flex items-center gap-1.5 rounded-full border border-[var(--accent-blue)]/40 bg-[var(--accent-blue-soft)] px-3 py-1 text-xs font-medium text-[var(--accent-blue)] hover:opacity-90"
                onclick={() => cockpit.openWorkflowLauncher()}
              >
                <Icon name="layers" size={12} />
                <span>Start Supervised Skill Chain</span>
              </button>
            {/if}
          </div>
        </div>
      </div>
    {:else}
      <div class="mx-auto w-full max-w-[780px]">
        <div class="divide-y divide-[var(--border-subtle)]/50">
          {#each messages as msg, idx (msg.id)}
            <MessageItem
              message={msg}
              isStreaming={cockpit.activeSession.status === 'streaming' &&
                idx === messages.length - 1 &&
                msg.role === 'assistant'}
            />
          {/each}
        </div>

        {#if activeRun && awaitingGate}
          <DecisionGateCard run={activeRun} gate={awaitingGate} />
        {/if}
      </div>
    {/if}
  </div>

  {#if !stickToBottom && messages.length > 0}
    <button
      type="button"
      class="absolute bottom-3 left-1/2 flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1 text-xs font-medium text-[var(--text-primary)] shadow-lg transition hover:bg-[var(--bg-active)]"
      onclick={jumpToLatest}
    >
      <Icon name="arrow-down" size={12} />
      <span>Latest</span>
    </button>
  {/if}
</section>
