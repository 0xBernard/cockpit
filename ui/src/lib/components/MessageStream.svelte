<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import CornerTicks from './CornerTicks.svelte';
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
  class="nasa-grid-canvas relative flex min-h-0 flex-1 flex-col overflow-hidden"
  aria-label="Message stream"
>
  <!-- Subtle corner registration ticks on main canvas -->
  <CornerTicks inset={10} size={11} />

  {#if activeRun}
    {@const pending = cockpit.pendingRunActions.has(activeRun.id)}
    <div
      class="relative z-10 shrink-0 border-b border-[var(--border-strong)] bg-[var(--bg-surface)] px-5 py-1.5 sm:px-8 nasa-manual-pad"
      role="region"
      aria-label="Workflow status"
    >
      <div class="mx-auto flex w-full max-w-[820px] flex-wrap items-center justify-between gap-2">
        <div class="flex min-w-0 flex-wrap items-center gap-2.5">
          <span
            class="mc-mono inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10.5px] font-semibold uppercase tracking-[0.06em] {activeRun.status ===
            'awaiting_decision'
              ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
              : activeRun.status === 'running'
                ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                : activeRun.status === 'completed'
                  ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                  : activeRun.status === 'unknown'
                    ? 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]'
                    : activeRun.status === 'interrupted'
                      ? 'border-[var(--accent-amber-border)] bg-[var(--bg-elevated)] text-[var(--accent-amber-badge)]'
                      : 'border-[var(--line)] bg-[var(--bg-elevated)] text-[var(--text-muted)]'}"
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
              class="mc-mono inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent-paper)]"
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
                  class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0.5 text-[10px] {isCurrent
                    ? activeRun.status === 'unknown'
                      ? 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] font-semibold text-[var(--accent-red)]'
                      : 'border-[var(--accent-paper-border)] bg-[var(--bg-elevated)] font-semibold text-[var(--text-primary)]'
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
          <button
            type="button"
            class="mc-label flex items-center gap-1.5 border border-[var(--border-strong)] px-2.5 py-1 text-[10px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            onclick={() => cockpit.openWorkflowRuns(activeRun.id)}
          >
            <Icon name="activity" size={12} />
            View run
          </button>
          {#if activeRun.status === 'unknown'}
            <button
              type="button"
              class="mc-label flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2.5 py-1 text-[10px] text-[var(--accent-amber-badge)] transition-colors duration-100 ease-out hover:border-[var(--accent-amber)]"
              disabled={pending}
              onclick={() => cockpit.resumeWorkflow(activeRun.id, true)}
            >
              <Icon name="refresh" size={11} />
              <span>CONFIRM RESUME</span>
            </button>
            <button
              type="button"
              class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] text-[var(--accent-red)] transition-colors duration-100 ease-out hover:bg-[var(--accent-red-soft)]"
              disabled={pending}
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {:else if activeRun.status === 'interrupted'}
            <button
              type="button"
              class="mc-label flex items-center gap-1 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[10px] text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)]"
              disabled={pending}
              onclick={() => cockpit.resumeWorkflow(activeRun.id)}
            >
              <Icon name="refresh" size={11} />
              <span>RESUME</span>
            </button>
            <button
              type="button"
              class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] text-[var(--accent-red)] transition-colors duration-100 ease-out hover:bg-[var(--accent-red-soft)]"
              disabled={pending}
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {:else if activeRun.status === 'running' || activeRun.status === 'awaiting_decision'}
            <button
              type="button"
              class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--accent-red-border)] hover:text-[var(--accent-red)]"
              disabled={pending}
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
    class="relative z-10 flex-1 overflow-y-auto px-5 py-5 sm:px-8 nasa-manual-pad"
  >
    {#if messages.length === 0 && !awaitingGate}
      <!-- Calm readiness empty state -->
      <div class="flex h-full items-center justify-center">
        <div
          class="w-full max-w-[440px] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-5 py-4"
        >
          <div class="flex items-center justify-between border-b border-[var(--line)] pb-2.5">
            <div class="flex items-center gap-2">
              <span class="mc-lamp prov-dot-{cockpit.activeProvider.accent}"></span>
              <span class="nasa-title text-[14px] text-[var(--text-primary)]">
                {cockpit.activeModel.display_name}
              </span>
            </div>
            <span class="mc-mono text-[11px] uppercase tracking-[0.06em] " style:color={cockpit.providerStatus === 'READY' ? 'var(--accent-green)' : 'var(--accent-amber)'}>
              {cockpit.providerStatus}
            </span>
          </div>

          <div class="mt-2.5 flex flex-wrap items-center gap-2 text-[12.5px] text-[var(--text-secondary)]">
            <span>{cockpit.activeProvider.name}</span>
            <span class="text-[var(--text-muted)]">·</span>
            <span>{cockpit.activeSession.mode === 'work' ? 'Work mode' : 'Chat mode'}</span>
            {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
              <span class="text-[var(--text-muted)]">·</span>
              <span class="mc-mono text-[11.5px] text-[var(--text-primary)]">
                {cockpit.activeWorkspace.name}
              </span>
            {/if}
          </div>

          {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
            <div class="mt-3.5 flex flex-wrap items-center gap-2 border-t border-[var(--line-muted)] pt-3">
              <button
                type="button"
                class="inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[12px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper)] hover:text-[var(--accent-paper)]"
                onclick={() => cockpit.openWorkflowLauncher()}
              >
                <Icon name="layers" size={12} />
                <span>Start chain</span>
              </button>
            </div>
          {/if}
        </div>
      </div>
    {:else}
      <div class="mx-auto w-full max-w-[820px]">
        <div class="divide-y divide-[var(--line)]">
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
      class="mc-label absolute bottom-3 left-1/2 z-20 flex -translate-x-1/2 items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1 text-[10.5px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper)] hover:text-[var(--accent-paper)]"
      style="box-shadow: var(--shadow-popover);"
      onclick={jumpToLatest}
    >
      <Icon name="arrow-down" size={11} />
      <span>LATEST</span>
    </button>
  {/if}
</section>
