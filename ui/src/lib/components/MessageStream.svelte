<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { quickHashHex } from '$lib/utils/format';
  import CornerTicks from './CornerTicks.svelte';
  import DecisionGateCard from './DecisionGateCard.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import MessageItem from './MessageItem.svelte';

  let scroller = $state<HTMLDivElement | null>(null);
  let stickToBottom = $state(true);

  let messages = $derived(cockpit.activeSession.messages);
  let activeRun = $derived(cockpit.activeWorkflowRun);
  let awaitingGate = $derived(cockpit.activeAwaitingGate);

  let sessionSerial = $derived(
    quickHashHex(cockpit.activeSession.id).slice(0, 4).toUpperCase()
  );
  let sessionDate = $derived(
    cockpit.activeSession.created_at ? cockpit.activeSession.created_at.slice(0, 10) : '2026-12-01'
  );
  let sessionMeta = $derived.by(() => {
    const parts: string[] = [];
    if (cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace) {
      parts.push(cockpit.activeWorkspace.name.toUpperCase());
      parts.push(cockpit.activeWorkspace.branch.toUpperCase());
    }
    parts.push(`SN ${sessionSerial}`, 'REV C', sessionDate);
    return parts.join(' · ');
  });

  let parsedDefSteps = $derived.by(() => {
    if (!activeRun) return [];
    try {
      const parsed = JSON.parse(activeRun.definition_json) as {
        steps?: Array<{ id: string; title: string; kind: string }>;
      };
      return parsed.steps ?? [];
    } catch {
      return [];
    }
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
  <!-- Signature Move 3: Corner registration/crop ticks on main drafting canvas -->
  <CornerTicks inset={10} size={11} />

  <!-- FIG. 01 — SESSION figure-plate header band (sits cleanly ON drafting sheet, clear of top corner ticks) -->
  <div class="relative z-10 shrink-0 px-6 pt-5 sm:px-9 nasa-manual-pad">
    <div class="mx-auto w-full max-w-[820px]">
      <FigurePlate
        fig="FIG. 01"
        title={cockpit.activeSession.mode === 'work' ? 'WORKSPACE SESSION' : 'SESSION'}
        meta={sessionMeta}
        code="CKPT-001/01"
        class="bg-[var(--bg-canvas)] px-2"
      />
    </div>
  </div>

  {#if activeRun}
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
                  : activeRun.status === 'interrupted'
                    ? 'border-[var(--accent-amber-border)] bg-[var(--bg-elevated)] text-[var(--accent-amber-badge)]'
                    : 'border-[var(--line)] bg-[var(--bg-elevated)] text-[var(--text-muted)]'}"
          >
            <Icon
              name={activeRun.status === 'awaiting_decision'
                ? 'shield'
                : activeRun.status === 'completed'
                  ? 'check'
                  : activeRun.status === 'interrupted'
                    ? 'alert'
                    : 'layers'}
              size={11}
            />
            <span>{activeRun.workflow_title}</span>
            <span class="opacity-60">·</span>
            <span>{activeRun.status.replace('_', ' ')}</span>
          </span>

          {#if parsedDefSteps.length > 0}
            <div class="hidden flex-wrap items-center gap-1 md:flex">
              {#each parsedDefSteps as defStep, idx (defStep.id)}
                {@const isCurrent =
                  (activeRun.status === 'running' ||
                    activeRun.status === 'awaiting_decision' ||
                    activeRun.status === 'interrupted') &&
                  activeRun.current_step_idx === idx}
                {@const isDone =
                  activeRun.status === 'completed' || idx < activeRun.current_step_idx}
                <span
                  class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0.5 text-[10px] {isCurrent
                    ? 'border-[var(--accent-paper-border)] bg-[var(--bg-elevated)] font-semibold text-[var(--text-primary)]'
                    : isDone
                      ? 'border-transparent text-[var(--accent-green)]'
                      : 'border-transparent text-[var(--text-muted)]'}"
                >
                  {String(idx + 1).padStart(2, '0')} {defStep.title}
                </span>
              {/each}
            </div>
          {/if}
        </div>

        <div class="flex shrink-0 items-center gap-1.5">
          {#if activeRun.status === 'interrupted'}
            <button
              type="button"
              class="mc-label flex items-center gap-1 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[10px] text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)]"
              onclick={() => cockpit.resumeWorkflow(activeRun.id)}
            >
              <Icon name="refresh" size={11} />
              <span>RESUME</span>
            </button>
            <button
              type="button"
              class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] text-[var(--accent-red)] transition-colors duration-100 ease-out hover:bg-[var(--accent-red-soft)]"
              onclick={() => cockpit.abortWorkflow(activeRun.id)}
            >
              ABORT
            </button>
          {:else if activeRun.status === 'running' || activeRun.status === 'awaiting_decision'}
            <button
              type="button"
              class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--accent-red-border)] hover:text-[var(--accent-red)]"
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
      <!-- Empty state: Figure-plate treatment (FIG. 00 — NO SIGNAL + one mono line) -->
      <div class="flex h-full items-center justify-center">
        <div
          class="w-full max-w-[460px] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-5 py-4"
        >
          <FigurePlate fig="FIG. 00" title="NO SIGNAL" code="CKPT-001/00" />

          <div class="mc-mono mt-3 flex flex-wrap items-center gap-2 text-[11px] uppercase tracking-[0.06em] text-[var(--text-secondary)]">
            <span class="mc-lamp prov-dot-{cockpit.activeProvider.accent}"></span>
            <span class="font-medium text-[var(--text-primary)]">{cockpit.activeProvider.name}</span>
            <span class="text-[var(--text-muted)]">·</span>
            <span>{cockpit.activeModel.display_name}</span>
            {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
              <span class="text-[var(--text-muted)]">·</span>
              <span>{cockpit.activeWorkspace.name}</span>
            {/if}
            <span class="text-[var(--text-muted)]">·</span>
            <span class="text-[var(--text-muted)]">STANDBY</span>
          </div>

          {#if (cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace) || cockpit.isDesktop}
            <div class="mt-3.5 flex flex-wrap items-center gap-2 border-t border-[var(--line-muted)] pt-3">
              {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
                <button
                  type="button"
                  class="mc-label inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[10px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper)] hover:text-[var(--accent-paper)]"
                  onclick={() => cockpit.openWorkflowLauncher()}
                >
                  <Icon name="layers" size={11} />
                  <span>START CHAIN</span>
                </button>
              {/if}
              {#if cockpit.isDesktop}
                <button
                  type="button"
                  class="mc-label inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2.5 py-1 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  disabled={cockpit.activeSession.status === 'streaming'}
                  onclick={() => cockpit.runDesktopIpcSmokeTest()}
                >
                  <Icon name="terminal" size={11} class="text-[var(--accent-green)]" />
                  <span>STREAM_MOCK_TURN</span>
                </button>
              {/if}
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
