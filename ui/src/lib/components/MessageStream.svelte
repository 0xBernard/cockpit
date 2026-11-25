<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from './Icon.svelte';
  import MessageItem from './MessageItem.svelte';

  let scroller = $state<HTMLDivElement | null>(null);
  let stickToBottom = $state(true);

  let messages = $derived(cockpit.activeSession.messages);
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
  <div
    bind:this={scroller}
    onscroll={handleScroll}
    class="flex-1 overflow-y-auto px-4 py-5 sm:px-7"
  >
    {#if messages.length === 0}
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
          {#if cockpit.isDesktop}
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-xs text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              disabled={cockpit.activeSession.status === 'streaming'}
              onclick={() => cockpit.runDesktopIpcSmokeTest()}
            >
              <Icon name="terminal" size={12} class="text-[var(--accent-green)]" />
              <span>stream_mock_turn</span>
            </button>
          {/if}
        </div>
      </div>
    {:else}
      <div class="mx-auto w-full max-w-[780px] divide-y divide-[var(--border-subtle)]/50">
        {#each messages as msg, idx (msg.id)}
          <MessageItem
            message={msg}
            isStreaming={cockpit.activeSession.status === 'streaming' &&
              idx === messages.length - 1 &&
              msg.role === 'assistant'}
          />
        {/each}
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
