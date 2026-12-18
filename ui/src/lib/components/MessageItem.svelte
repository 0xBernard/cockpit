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
  let isToolLimited = $derived(
    Boolean(
      message.tool_limit_reached ||
        message.stop_reason === 'tool_round_limit_synthesized' ||
        message.stop_reason === 'tool_round_limit' ||
        message.warnings.some(
          (w) =>
            w.code === 'tool_limit_reached' ||
            w.code === 'tool_round_limit_synthesized' ||
            w.code === 'tool_round_limit'
        )
    )
  );
  let cacheRate = $derived(
    message.usage
      ? computeCacheHitRate(message.usage.input_tokens, message.usage.cache_read_tokens)
      : null
  );

  function formatClock(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return '';
    return d.toLocaleTimeString(undefined, {
      hour12: false,
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit'
    });
  }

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
      btn.textContent = 'COPIED';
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
    return `${(prov?.name ?? inv.target_provider ?? 'SUBAGENT').toUpperCase()} · ${(
      mod?.display_name ?? shortModelLabel(inv.target_model ?? null)
    ).toUpperCase()}`;
  }
</script>

{#if message.role === 'handoff'}
  <!-- Mid-conversation model switch hairline rule -->
  <div class="group py-4">
    <div class="flex items-center gap-3">
      <div class="h-px flex-1 bg-[var(--line)]"></div>
      <div
        class="mc-mono flex flex-wrap items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[10.5px] uppercase tracking-[0.06em] text-[var(--text-secondary)]"
      >
        <span class="mc-lamp prov-dot-{provider?.accent ?? 'gemini'}"></span>
        <span class="font-medium text-[var(--text-primary)]">{message.content_md}</span>
        {#if message.handoff_meta}
          <span class="text-[var(--text-muted)]">·</span>
          <span
            class={message.handoff_meta.reused_binding
              ? 'text-[var(--accent-green)]'
              : 'text-[var(--text-muted)]'}
          >
            {message.handoff_meta.reused_binding
              ? `WARM Δ #${message.handoff_meta.synced_from_seq}`
              : message.transport_kind === 'openai_compat'
                ? 'REPLAYING HISTORY'
                : 'FRESH THREAD'}
          </span>
        {/if}
      </div>
      <div class="h-px flex-1 bg-[var(--line)]"></div>
    </div>
  </div>
{:else if message.role === 'user'}
  <!-- User message: hairline-bordered block sitting ON the grid -->
  <div class="group py-3.5">
    <div
      class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]"
    >
      <div
        class="flex items-center justify-between gap-2 border-b border-[var(--line)] px-3.5 py-1.5"
      >
        <div class="flex min-w-0 flex-wrap items-center gap-2">
          <span class="mc-label text-[var(--accent-paper)]">
            OPR · SEQ {String(message.seq).padStart(3, '0')}
          </span>
          {#if message.attachments.length > 0}
            <div class="flex flex-wrap items-center gap-1.5">
              {#each message.attachments as att (att.id)}
                <span
                  class="mc-mono inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10.5px] text-[var(--text-secondary)]"
                  title={att.path}
                >
                  <Icon
                    name={att.kind === 'image' ? 'image' : 'file-code'}
                    size={11}
                    class="text-[var(--accent-paper)]"
                  />
                  <span>{att.name}</span>
                </span>
              {/each}
            </div>
          {/if}
        </div>
        <time
          datetime={message.created_at}
          title={message.created_at}
          class="mc-mono shrink-0 text-[10.5px] text-[var(--text-muted)] opacity-0 transition-opacity duration-100 ease-out group-hover:opacity-100 group-focus-within:opacity-100"
        >
          {formatClock(message.created_at)}
        </time>
      </div>

      <div
        class="mc-user-body px-3.5 py-2.5 text-[14px] leading-[21px] text-[var(--text-primary)] whitespace-pre-wrap"
      >
        {@html renderUserText(message.content_md)}
      </div>
    </div>
  </div>
{:else}
  <!-- Assistant message: clean technical manual prose block -->
  <article class="group py-4">
    <!-- Spec-callout provenance metadata bar -->
    <div class="mb-2.5 flex items-center justify-between gap-2 border-b border-[var(--rule-major)] pb-1.5">
      <div class="mc-mono flex min-w-0 flex-wrap items-center gap-1.5 text-[10.5px] uppercase tracking-[0.06em]">
        <span
          class="mc-lamp {isStreaming
            ? 'mc-lamp-live animate-pulse-dot'
            : isToolLimited
              ? 'bg-[var(--accent-amber)]'
              : `prov-dot-${provider?.accent ?? 'gemini'}`}"
        ></span>
        <span class="font-semibold text-[var(--text-primary)]">
          {provider?.name ?? message.provider_id ?? 'ASSISTANT'}
        </span>
        <span class="text-[var(--text-muted)]">·</span>
        <span class="font-medium text-[var(--text-secondary)]">
          {model?.display_name ?? shortModelLabel(message.model_id)}
        </span>
        {#if message.reasoning_effort}
          <span class="text-[var(--text-muted)]">·</span>
          <span class="text-[var(--text-muted)]">
            {message.reasoning_effort}
          </span>
        {/if}
        {#if message.transport_kind}
          <span class="text-[var(--text-muted)]">·</span>
          <span class="text-[var(--text-muted)]">
            {message.transport_kind}
          </span>
        {/if}
        {#if isToolLimited}
          <span class="rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0 text-[9.5px] font-semibold text-[var(--accent-amber-badge)]">
            TOOL LIMIT
          </span>
        {/if}
      </div>

      <time
        datetime={message.created_at}
        title={message.created_at}
        class="mc-mono shrink-0 text-[10px] text-[var(--text-muted)] opacity-0 transition-opacity duration-100 ease-out group-hover:opacity-100 group-focus-within:opacity-100"
      >
        SEQ {String(message.seq).padStart(3, '0')} · {formatClock(message.created_at)}
      </time>
    </div>

    <!-- Timeout & Partial Preservation Banner -->
    {#if message.timeout_kind || message.stop_reason === 'timeout' || message.warnings.some((w) => w.code.includes('timeout'))}
      <div
        class="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-2 text-xs text-[var(--accent-red)]"
        role="status"
      >
        <div class="flex items-center gap-2">
          <Icon name="alert" size={13} />
          <span class="mc-mono font-semibold uppercase">
            {message.timeout_kind ? `${message.timeout_kind} timeout` : 'timeout'}
          </span>
          {#if message.timeout_source}
            <span class="mc-mono text-[11px] text-[var(--text-secondary)]">
              ({message.timeout_source})
            </span>
          {/if}
        </div>
        {#if message.content_md || message.reasoning_md || message.usage}
          <span class="mc-mono text-[10.5px] text-[var(--text-secondary)]">
            Partial output &amp; usage preserved
          </span>
        {/if}
      </div>
    {/if}

    <!-- Tool Limit Reached Banner -->
    {#if isToolLimited}
      <div
        class="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-3 py-2 text-xs text-[var(--accent-amber-badge)]"
        role="status"
      >
        <div class="flex items-center gap-2">
          <Icon name="alert" size={13} />
          <span class="mc-mono font-semibold uppercase">
            tool_limit_reached
          </span>
          {#if message.stop_reason === 'tool_round_limit_synthesized'}
            <span class="mc-mono text-[11px] text-[var(--text-primary)]">
              (tool_round_limit_synthesized · tools disabled)
            </span>
          {/if}
        </div>
        {#if message.content_md || message.reasoning_md || message.usage}
          <span class="mc-mono text-[10.5px] text-[var(--text-secondary)]">
            {message.stop_reason === 'tool_round_limit_synthesized'
              ? 'Synthesized partial findings preserved'
              : 'Partial output & usage preserved'}
          </span>
        {/if}
      </div>
    {/if}

    <!-- Non-fatal warning banners -->
    {#if message.warnings.length > 0}
      <div class="mb-3 space-y-1.5">
        {#each message.warnings as w, idx (`${w.code}-${idx}`)}
          <div
            class="flex items-start gap-2 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] border-l-2 border-l-[var(--accent-amber)] bg-[var(--accent-amber-soft)] px-3 py-2 text-xs text-[var(--accent-amber-badge)]"
          >
            <Icon name="alert" size={13} class="mt-0.5" />
            <div>
              <span class="mc-mono font-semibold uppercase">{w.code}:</span>
              <span class="ml-1.5 text-[var(--text-primary)]">{w.message}</span>
            </div>
          </div>
        {/each}
      </div>
    {/if}

    <!-- Collapsible Reasoning Block -->
    {#if message.reasoning_md}
      <div class="mb-3 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
        <button
          type="button"
          class="flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
          onclick={() => (reasoningExpanded = !reasoningExpanded)}
        >
          <span class="flex items-center gap-2">
            <Icon name="brain" size={12} class="text-[var(--text-muted)]" />
            <span class="mc-label text-[var(--text-secondary)]">
              {isStreaming && !message.content_md ? 'THINKING' : 'REASONING'}
            </span>
            {#if message.reasoning_duration_ms}
              <span class="mc-mono text-[10.5px] text-[var(--text-muted)]">
                · {formatDuration(message.reasoning_duration_ms)}
              </span>
            {/if}
          </span>
          <Icon
            name={reasoningExpanded ? 'chevron-down' : 'chevron-right'}
            size={12}
            class="text-[var(--text-muted)]"
          />
        </button>

        {#if reasoningExpanded}
          <div
            class="border-t border-[var(--line)] bg-[var(--bg-code)] px-3 py-2.5 text-[12.5px] leading-relaxed whitespace-pre-wrap text-[var(--text-secondary)]"
          >
            {message.reasoning_md}
          </div>
        {/if}
      </div>
    {/if}

    <!-- Inline Tool & Subagent Invocations -->
    {#if message.tool_invocations.length > 0}
      <div class="mb-3 space-y-1.5">
        {#each message.tool_invocations as inv (inv.id)}
          {#if inv.is_subagent}
            {@const subProv = cockpit.getProvider(inv.target_provider ?? null)}
            <div
              class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]"
            >
              <div class="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                <div class="flex min-w-0 flex-wrap items-center gap-2 text-xs">
                  <Icon name="bot" size={13} class="text-[var(--accent-paper)]" />
                  <span class="mc-lamp prov-dot-{subProv?.accent ?? 'opencode'}"></span>
                  <span class="mc-mono text-[11px] font-medium uppercase tracking-[0.04em] text-[var(--text-primary)]">
                    {subagentSummary(inv)}
                  </span>
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[10px] uppercase text-[var(--text-muted)]"
                  >
                    {inv.target_mode ?? 'readonly'}
                  </span>
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[10px] font-semibold uppercase {inv.status === 'running'
                      ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                      : inv.status === 'ok'
                        ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                        : 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
                  >
                    {inv.status}
                  </span>
                  {#if inv.duration_ms !== null}
                    <span class="mc-mono text-[10.5px] text-[var(--text-muted)]">
                      · {formatDuration(inv.duration_ms)}
                    </span>
                  {/if}
                  {#if inv.usage}
                    <span class="mc-mono hidden text-[10.5px] text-[var(--text-muted)] sm:inline">
                      · {formatTokens(inv.usage.input_tokens)} IN · {formatTokens(inv.usage.output_tokens)} OUT
                    </span>
                  {/if}
                </div>

                <div class="flex items-center gap-1.5">
                  <button
                    type="button"
                    class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                    onclick={() => toggleTool(inv.id)}
                  >
                    {expandedTools[inv.id] ? 'HIDE' : 'PREVIEW'}
                  </button>
                  <button
                    type="button"
                    class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-2 py-0.5 text-[10px] text-[var(--accent-paper)] transition-colors duration-100 ease-out hover:bg-[var(--bg-elevated)]"
                    onclick={() => cockpit.inspectSubagent(inv.id)}
                  >
                    INSPECT →
                  </button>
                </div>
              </div>

              {#if expandedTools[inv.id]}
                <div class="border-t border-[var(--line)] bg-[var(--bg-code)] px-3 py-2.5 text-xs">
                  {#if inv.prompt_text}
                    <p class="mb-2 text-[12px] text-[var(--text-muted)]">
                      <span class="mc-label mr-1.5 text-[var(--text-secondary)]">TASK</span>
                      {inv.prompt_text}
                    </p>
                  {/if}
                  {#if inv.result_text}
                    <div class="md-prose text-xs">
                      {@html renderMarkdown(inv.result_text)}
                    </div>
                  {:else}
                    <p class="mc-mono text-[11px] text-[var(--text-muted)]">RUNNING…</p>
                  {/if}
                </div>
              {/if}
            </div>
          {:else}
            <!-- Standard CLI tool invocation -->
            <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
              <button
                type="button"
                class="flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-xs transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
                onclick={() => toggleTool(inv.id)}
              >
                <span class="flex min-w-0 items-center gap-2">
                  <Icon name="terminal" size={12} class="text-[var(--text-muted)]" />
                  <span class="mc-mono text-[11.5px] font-medium text-[var(--text-primary)]">
                    {inv.tool_name}
                  </span>
                  {#if typeof inv.args_json.path === 'string'}
                    <span class="mc-mono truncate text-[11px] text-[var(--text-muted)]">
                      · {inv.args_json.path}
                    </span>
                  {/if}
                </span>
                <span class="mc-mono flex shrink-0 items-center gap-2 text-[10.5px]">
                  <span
                    class="uppercase font-semibold {inv.status === 'ok'
                      ? 'text-[var(--accent-green)]'
                      : inv.status === 'running'
                        ? 'text-[var(--accent-paper)]'
                        : 'text-[var(--accent-red)]'}"
                  >
                    {inv.status}
                  </span>
                  {#if inv.duration_ms !== null}
                    <span class="text-[var(--text-muted)]">
                      · {formatDuration(inv.duration_ms)}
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
                  class="mc-mono border-t border-[var(--line)] bg-[var(--bg-code)] px-3 py-2 text-[11.5px] text-[var(--text-secondary)]"
                >
                  <div class="mc-label mb-1 text-[10px] text-[var(--text-muted)]">ARGS</div>
                  <pre class="m-0 overflow-x-auto">{JSON.stringify(inv.args_json, null, 2)}</pre>
                  {#if inv.result_text}
                    <div class="mc-label mt-2.5 mb-1 border-t border-[var(--line)] pt-2 text-[10px] text-[var(--text-muted)]">
                      OUTPUT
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
      <div class="flex items-center gap-2 py-1">
        <span class="mc-lamp mc-lamp-live animate-pulse-dot"></span>
        <span class="mc-label text-[var(--accent-paper)]">STREAMING</span>
      </div>
    {/if}

    <!-- Spec-callout telemetry micro-footer -->
    {#if !isStreaming && (message.usage || message.content_md)}
      <div
        class="mt-3 flex flex-wrap items-center justify-between gap-2 text-[10.5px] text-[var(--text-muted)]"
      >
        <div
          class="mc-mono flex flex-wrap items-center gap-1.5 uppercase tracking-[0.04em]"
          title={message.usage ? summarizeUsageTooltip(message.usage) : undefined}
        >
          {#if message.usage}
            {#if message.usage.latency_ms !== null}
              <span>{formatDuration(message.usage.latency_ms)}</span>
              <span>·</span>
            {/if}
            <span>
              {formatTokens(message.usage.input_tokens)} IN · {formatTokens(message.usage.output_tokens)} OUT
            </span>
            {#if cacheRate !== null}
              <span>·</span>
              <span class="text-[var(--accent-green)]">{cacheRate}% CACHED</span>
            {/if}
            {#if message.usage.usage_source !== 'exact'}
              <span
                class="rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1 py-0 text-[9.5px] uppercase"
              >
                {message.usage.usage_source === 'estimated' ? '~EST' : 'N/A'}
              </span>
            {/if}
          {/if}
        </div>

        <div class="flex items-center gap-1 opacity-0 transition-opacity duration-100 ease-out group-hover:opacity-100 group-focus-within:opacity-100">
          <button
            type="button"
            class="mc-label flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            onclick={copyFullMessage}
            title="Copy Markdown"
          >
            <Icon name={copiedMessage ? 'check' : 'copy'} size={11} />
            <span>{copiedMessage ? 'COPIED' : 'COPY'}</span>
          </button>
        </div>
      </div>
    {/if}
  </article>
{/if}
