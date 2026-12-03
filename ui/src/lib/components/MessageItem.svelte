<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { Message, ToolInvocation } from '$lib/types/cockpit';
  import {
    computeCacheHitRate,
    formatDuration,
    formatTokens,
    shortModelLabel,
    summarizeUsageTooltip
  } from '$lib/utils/format';
  import { renderMarkdown, renderUserText } from '$lib/utils/markdown';
  import Icon from './Icon.svelte';

  let {
    message,
    isStreaming = false
  }: {
    message: Message;
    isStreaming?: boolean;
  } = $props();

  let reasoningExpanded = $state(false);
  let expandedTools = $state<Record<string, boolean>>({});
  let copiedMessage = $state(false);

  let provider = $derived(cockpit.getProvider(message.provider_id));
  let model = $derived(cockpit.getModel(message.provider_id, message.model_id));
  let renderedHtml = $derived(renderMarkdown(message.content_md));
  let cacheRate = $derived(
    message.usage
      ? computeCacheHitRate(message.usage.input_tokens, message.usage.cache_read_tokens)
      : null
  );

  function toggleTool(id: string) {
    expandedTools = { ...expandedTools, [id]: !expandedTools[id] };
  }

  async function copyFullMessage() {
    try {
      await navigator.clipboard.writeText(message.content_md);
      copiedMessage = true;
      setTimeout(() => (copiedMessage = false), 1500);
    } catch {
      cockpit.pushToast('Clipboard unavailable in this context.', 'warning');
    }
  }

  async function handleMarkdownClick(e: MouseEvent) {
    const target = e.target as HTMLElement | null;
    const btn = target?.closest<HTMLButtonElement>('[data-copy-code]');
    if (!btn) return;
    const raw = btn.getAttribute('data-copy-code');
    if (!raw) return;
    try {
      await navigator.clipboard.writeText(decodeURIComponent(raw));
      const original = btn.textContent;
      btn.textContent = 'Copied';
      setTimeout(() => {
        btn.textContent = original ?? 'Copy';
      }, 1400);
    } catch {
      cockpit.pushToast('Could not copy code block.', 'warning');
    }
  }

  function subagentSummary(inv: ToolInvocation): string {
    const prov = cockpit.getProvider(inv.target_provider ?? null);
    const mod = cockpit.getModel(inv.target_provider ?? null, inv.target_model ?? null);
    return `${prov?.name ?? inv.target_provider ?? 'Subagent'} · ${
      mod?.display_name ?? shortModelLabel(inv.target_model ?? null)
    }`;
  }
</script>

{#if message.role === 'handoff'}
  <!-- Mid-conversation model switch divider (§3 & §11.5) -->
  <div class="my-5 flex items-center gap-3">
    <div class="h-px flex-1 bg-[var(--border-subtle)]"></div>
    <div
      class="flex flex-wrap items-center gap-2 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-[0.7rem] text-[var(--text-secondary)]"
    >
      <span class="h-1.5 w-1.5 rounded-full prov-dot-{provider?.accent ?? 'gemini'}"></span>
      <span class="font-medium text-[var(--text-primary)]">{message.content_md}</span>
      {#if message.handoff_meta}
        <span class="text-[var(--text-muted)]">·</span>
        <span
          class={message.handoff_meta.reused_binding
            ? 'text-[var(--accent-green)]'
            : 'text-[var(--text-muted)]'}
        >
          {message.handoff_meta.reused_binding
            ? `Resumed existing binding (last synced #${message.handoff_meta.synced_from_seq})`
            : message.transport_kind === 'openai_compat'
              ? 'Replaying thread history'
              : 'Started fresh provider thread (prior messages not re-seeded)'}
        </span>
      {/if}
    </div>
    <div class="h-px flex-1 bg-[var(--border-subtle)]"></div>
  </div>
{:else if message.role === 'user'}
  <!-- User message -->
  <div class="group flex justify-end py-2">
    <div class="max-w-[82%] space-y-2">
      {#if message.attachments.length > 0}
        <div class="flex flex-wrap justify-end gap-1.5">
          {#each message.attachments as att (att.id)}
            <span
              class="inline-flex items-center gap-1.5 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[0.72rem] text-[var(--text-secondary)]"
              title={att.path}
            >
              <Icon
                name={att.kind === 'image' ? 'image' : 'file-code'}
                size={12}
                class="text-[var(--accent-blue)]"
              />
              <span class="font-mono-code">{att.name}</span>
            </span>
          {/each}
        </div>
      {/if}

      <div
        class="rounded-2xl rounded-tr-sm border border-[var(--border-subtle)] bg-[var(--bg-user-bubble)] px-4 py-2.5 text-[0.92rem] leading-relaxed text-[var(--text-primary)] whitespace-pre-wrap"
      >
        {@html renderUserText(message.content_md)}
      </div>
    </div>
  </div>
{:else}
  <!-- Assistant message -->
  <article class="group py-3">
    <!-- Provenance header (essential across mid-thread provider switches) -->
    <div class="mb-2 flex items-center gap-2 text-xs">
      <span
        class="h-2 w-2 rounded-full prov-dot-{provider?.accent ?? 'gemini'} {isStreaming
          ? 'animate-pulse-dot'
          : ''}"
      ></span>
      <span class="font-semibold text-[var(--text-primary)]">
        {provider?.name ?? message.provider_id ?? 'Assistant'}
      </span>
      <span class="text-[var(--text-muted)]">/</span>
      <span class="font-medium text-[var(--text-secondary)]">
        {model?.display_name ?? shortModelLabel(message.model_id)}
      </span>
      {#if message.reasoning_effort}
        <span
          class="rounded bg-[var(--bg-hover)] px-1.5 py-[1px] text-[0.64rem] capitalize text-[var(--text-muted)]"
        >
          {message.reasoning_effort}
        </span>
      {/if}
      {#if message.transport_kind}
        <span class="font-mono-code text-[0.64rem] text-[var(--text-muted)]">
          {message.transport_kind}
        </span>
      {/if}
    </div>

    <!-- Non-fatal warning banners (TurnEvent::Warning) -->
    {#if message.warnings.length > 0}
      <div class="mb-2.5 space-y-1.5">
        {#each message.warnings as w, idx (`${w.code}-${idx}`)}
          <div
            class="flex items-start gap-2 rounded-lg border border-[var(--accent-amber)]/35 bg-[var(--accent-amber-soft)] px-3 py-2 text-xs text-[var(--accent-amber)]"
          >
            <Icon name="alert" size={14} class="mt-0.5" />
            <div>
              <span class="font-mono-code font-semibold">{w.code}:</span>
              <span class="ml-1 text-[var(--text-primary)]">{w.message}</span>
            </div>
          </div>
        {/each}
      </div>
    {/if}

    <!-- Collapsible Reasoning Block -->
    {#if message.reasoning_md}
      <div class="mb-2.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <button
          type="button"
          class="flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
          onclick={() => (reasoningExpanded = !reasoningExpanded)}
        >
          <span class="flex items-center gap-1.5">
            <Icon name="brain" size={13} class="text-[var(--text-muted)]" />
            <span class="font-medium">
              {isStreaming && !message.content_md ? 'Thinking…' : 'Reasoning'}
            </span>
            {#if message.reasoning_duration_ms}
              <span class="tabular-nums text-[0.7rem] text-[var(--text-muted)]">
                · {formatDuration(message.reasoning_duration_ms)}
              </span>
            {/if}
          </span>
          <Icon
            name={reasoningExpanded ? 'chevron-down' : 'chevron-right'}
            size={13}
            class="text-[var(--text-muted)]"
          />
        </button>

        {#if reasoningExpanded}
          <div
            class="border-t border-[var(--border-subtle)] px-3 py-2.5 text-xs leading-relaxed whitespace-pre-wrap text-[var(--text-secondary)]"
          >
            {message.reasoning_md}
          </div>
        {/if}
      </div>
    {/if}

    <!-- Inline Tool & Subagent Cards (§5) -->
    {#if message.tool_invocations.length > 0}
      <div class="mb-3 space-y-1.5">
        {#each message.tool_invocations as inv (inv.id)}
          {#if inv.is_subagent}
            {@const subProv = cockpit.getProvider(inv.target_provider ?? null)}
            <div
              class="rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] transition hover:border-[var(--accent-blue)]/50"
            >
              <div class="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                <div class="flex min-w-0 items-center gap-2 text-xs">
                  <span
                    class="flex h-5 w-5 items-center justify-center rounded-md bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]"
                  >
                    <Icon name="bot" size={12} />
                  </span>
                  <span class="h-1.5 w-1.5 rounded-full prov-dot-{subProv?.accent ?? 'opencode'}"></span>
                  <span class="font-medium text-[var(--text-primary)]">
                    {subagentSummary(inv)}
                  </span>
                  <span
                    class="rounded border border-[var(--border-subtle)] px-1.5 py-[1px] text-[0.64rem] text-[var(--text-muted)]"
                  >
                    {inv.target_mode ?? 'readonly'}
                  </span>
                  <span
                    class="rounded px-1.5 py-[1px] text-[0.64rem] font-medium {inv.status === 'running'
                      ? 'bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]'
                      : inv.status === 'ok'
                        ? 'bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                        : 'bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
                  >
                    {inv.status}
                  </span>
                  {#if inv.duration_ms !== null}
                    <span class="tabular-nums text-[0.68rem] text-[var(--text-muted)]">
                      {formatDuration(inv.duration_ms)}
                    </span>
                  {/if}
                  {#if inv.usage}
                    <span class="tabular-nums hidden text-[0.68rem] text-[var(--text-muted)] sm:inline">
                      · {formatTokens(inv.usage.input_tokens)} in / {formatTokens(inv.usage.output_tokens)} out
                    </span>
                  {/if}
                </div>

                <div class="flex items-center gap-1.5">
                  <button
                    type="button"
                    class="rounded-md px-2 py-1 text-[0.7rem] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    onclick={() => toggleTool(inv.id)}
                  >
                    {expandedTools[inv.id] ? 'Hide' : 'Preview'}
                  </button>
                  <button
                    type="button"
                    class="rounded-md bg-[var(--bg-hover)] px-2 py-1 text-[0.7rem] font-medium text-[var(--accent-blue)] hover:bg-[var(--bg-active)]"
                    onclick={() => cockpit.inspectSubagent(inv.id)}
                  >
                    Inspect →
                  </button>
                </div>
              </div>

              {#if expandedTools[inv.id]}
                <div class="border-t border-[var(--border-subtle)] bg-[var(--bg-canvas)]/50 px-3 py-2.5 text-xs">
                  {#if inv.prompt_text}
                    <p class="mb-2 text-[0.72rem] text-[var(--text-muted)]">
                      <strong class="text-[var(--text-secondary)]">Task:</strong>
                      {inv.prompt_text}
                    </p>
                  {/if}
                  {#if inv.result_text}
                    <div class="md-prose text-xs">
                      {@html renderMarkdown(inv.result_text)}
                    </div>
                  {:else}
                    <p class="text-[var(--text-muted)]">Waiting for subagent result…</p>
                  {/if}
                </div>
              {/if}
            </div>
          {:else}
            <!-- Standard workspace CLI tool card -->
            <div class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
              <button
                type="button"
                class="flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-xs hover:bg-[var(--bg-hover)]"
                onclick={() => toggleTool(inv.id)}
              >
                <span class="flex min-w-0 items-center gap-2">
                  <Icon name="terminal" size={12} class="text-[var(--text-muted)]" />
                  <span class="font-mono-code font-medium text-[var(--text-primary)]">
                    {inv.tool_name}
                  </span>
                  {#if typeof inv.args_json.path === 'string'}
                    <span class="font-mono-code truncate text-[0.7rem] text-[var(--text-muted)]">
                      {inv.args_json.path}
                    </span>
                  {/if}
                </span>
                <span class="flex shrink-0 items-center gap-2 text-[0.68rem]">
                  <span
                    class={inv.status === 'ok'
                      ? 'text-[var(--accent-green)]'
                      : inv.status === 'running'
                        ? 'text-[var(--accent-blue)]'
                        : 'text-[var(--accent-red)]'}
                  >
                    {inv.status}
                  </span>
                  {#if inv.duration_ms !== null}
                    <span class="tabular-nums text-[var(--text-muted)]">
                      {formatDuration(inv.duration_ms)}
                    </span>
                  {/if}
                  <Icon
                    name={expandedTools[inv.id] ? 'chevron-down' : 'chevron-right'}
                    size={12}
                    class="text-[var(--text-muted)]"
                  />
                </span>
              </button>

              {#if expandedTools[inv.id]}
                <div
                  class="font-mono-code border-t border-[var(--border-subtle)] bg-[var(--bg-code)] px-3 py-2 text-[0.72rem] text-[var(--text-secondary)]"
                >
                  <div class="mb-1 text-[0.66rem] uppercase tracking-wider text-[var(--text-muted)]">
                    Args
                  </div>
                  <pre class="m-0 overflow-x-auto">{JSON.stringify(inv.args_json, null, 2)}</pre>
                  {#if inv.result_text}
                    <div class="mt-2 mb-1 text-[0.66rem] uppercase tracking-wider text-[var(--text-muted)]">
                      Output
                    </div>
                    <pre class="m-0 overflow-x-auto whitespace-pre-wrap">{inv.result_text}</pre>
                  {/if}
                </div>
              {/if}
            </div>
          {/if}
        {/each}
      </div>
    {/if}

    <!-- Markdown Message Content -->
    {#if message.content_md}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="md-prose" onclick={handleMarkdownClick}>
        {@html renderedHtml}
      </div>
    {:else if isStreaming}
      <div class="flex items-center gap-2 py-1 text-xs text-[var(--text-muted)]">
        <span class="animate-pulse-dot h-2 w-2 rounded-full bg-[var(--accent-blue)]"></span>
        <span>Streaming response…</span>
      </div>
    {/if}

    <!-- Micro-footer: usage stats + copy (§7) -->
    {#if !isStreaming && (message.usage || message.content_md)}
      <div
        class="mt-2.5 flex flex-wrap items-center justify-between gap-2 text-[0.7rem] text-[var(--text-muted)]"
      >
        <div
          class="tabular-nums flex flex-wrap items-center gap-2"
          title={message.usage ? summarizeUsageTooltip(message.usage) : undefined}
        >
          {#if message.usage}
            {#if message.usage.latency_ms !== null}
              <span>{formatDuration(message.usage.latency_ms)}</span>
              <span>·</span>
            {/if}
            <span>
              {formatTokens(message.usage.input_tokens)} in · {formatTokens(message.usage.output_tokens)} out
            </span>
            {#if cacheRate !== null}
              <span>·</span>
              <span class="text-[var(--accent-green)]">{cacheRate}% cached</span>
            {/if}
            {#if message.usage.usage_source !== 'exact'}
              <span
                class="rounded bg-[var(--bg-hover)] px-1 py-[1px] text-[0.62rem]"
              >
                {message.usage.usage_source === 'estimated' ? '~est' : 'n/a'}
              </span>
            {/if}
          {:else if message.stop_reason === 'mock_complete'}
            <span class="text-[var(--accent-green)]">IPC event channel verified</span>
          {/if}
        </div>

        <div class="flex items-center gap-1 opacity-70 transition group-hover:opacity-100">
          <button
            type="button"
            class="flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            onclick={copyFullMessage}
            title="Copy Markdown"
          >
            <Icon name={copiedMessage ? 'check' : 'copy'} size={12} />
            <span>{copiedMessage ? 'Copied' : 'Copy'}</span>
          </button>
        </div>
      </div>
    {/if}
  </article>
{/if}
