<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { QuotaWindow } from '$lib/types/cockpit';
  import { formatTokens, formatUsd } from '$lib/utils/format';
  import Icon from './Icon.svelte';

  type WindowFilter = 'today' | '7d' | '30d' | 'all';
  let windowFilter = $state<WindowFilter>('today');

  let sinceMs = $derived.by(() => {
    const now = Date.now();
    if (windowFilter === 'today') {
      return new Date(
        new Date().getFullYear(),
        new Date().getMonth(),
        new Date().getDate()
      ).getTime();
    }
    if (windowFilter === '7d') return now - 7 * 86_400_000;
    if (windowFilter === '30d') return now - 30 * 86_400_000;
    return undefined;
  });

  let totals = $derived.by(() => {
    let turns = 0;
    let input = 0;
    let output = 0;
    let paygSpend = 0;
    let hasPaygSpend = false;

    for (const p of cockpit.providers) {
      const summary = cockpit.getProviderUsageSummary(p.id, sinceMs);
      turns += summary.turns;
      input += summary.inputTokens;
      output += summary.outputTokens;
      if (summary.billingMode === 'payg' && summary.spendUsd !== null) {
        paygSpend += summary.spendUsd;
        hasPaygSpend = true;
      }
    }

    return {
      turns,
      totalTokens: input + output,
      paygSpend: hasPaygSpend ? paygSpend : null
    };
  });

  function quotaBarColor(pct: number | null): string {
    if (pct === null) return 'bg-[var(--border-strong)]';
    if (pct >= 90) return 'bg-[var(--accent-red)]';
    if (pct >= 75) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

  function creditsBarColor(remainingPct: number | null): string {
    if (remainingPct === null) return 'bg-[var(--border-strong)]';
    if (remainingPct <= 10) return 'bg-[var(--accent-red)]';
    if (remainingPct <= 25) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

  function shortWindowValue(w: QuotaWindow): string {
    if (w.used_percent !== null) return `${Math.round(w.used_percent)}%`;
    if (w.used_label) return w.used_label.split(' ')[0];
    return '—';
  }
</script>

<!-- Transparent dismiss backdrop -->
<button
  type="button"
  class="fixed inset-0 z-30 cursor-default bg-transparent"
  aria-label="Close usage menu"
  onclick={() => (cockpit.usagePopoverOpen = false)}
></button>

<!-- Side flyout panel anchored beside sidebar -->
<div
  class="fixed bottom-3 z-40 w-[372px] max-w-[calc(100vw-2rem)] overflow-hidden rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] {cockpit.sidebarCollapsed
    ? 'left-3'
    : 'left-[280px]'}"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Usage and credits summary"
>
  <!-- Header -->
  <div class="flex items-center justify-between border-b border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2">
    <div class="flex items-center gap-2">
      <Icon name="bar-chart" size={13} class="text-[var(--accent-paper)]" />
      <span class="text-[12.5px] font-semibold text-[var(--text-primary)]">Usage &amp; credits</span>
    </div>

    <div class="flex items-center gap-1.5">
      <div class="flex items-center rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] divide-x divide-[var(--line)]">
        {#each [
          { id: 'today', label: 'Today' },
          { id: '7d', label: '7D' },
          { id: '30d', label: '30D' },
          { id: 'all', label: 'All' }
        ] as opt (opt.id)}
          <button
            type="button"
            class="px-1.5 py-0.5 text-[10.5px] font-medium transition-colors duration-100 ease-out {windowFilter === opt.id
              ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
              : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
            onclick={() => (windowFilter = opt.id as WindowFilter)}
          >
            {opt.label}
          </button>
        {/each}
      </div>

      <button
        type="button"
        class="rounded-[var(--radius-ctrl)] p-1 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Refresh quotas & credits"
        aria-label="Refresh quotas and credits"
        disabled={cockpit.checkingQuotas}
        onclick={() => cockpit.refreshQuotas()}
      >
        <Icon name="refresh" size={11} class={cockpit.checkingQuotas ? 'animate-spin' : ''} />
      </button>

      <button
        type="button"
        class="rounded-[var(--radius-ctrl)] p-1 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Close (Esc)"
        aria-label="Close usage menu"
        onclick={() => (cockpit.usagePopoverOpen = false)}
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  </div>

  <!-- Summary KPI cells -->
  <div class="grid grid-cols-3 gap-px border-b border-[var(--border-strong)] bg-[var(--line)]">
    <div class="bg-[var(--bg-surface)] px-3 py-2">
      <div class="mc-mono text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">Turns</div>
      <div class="mc-mono mt-0.5 text-[15px] font-semibold text-[var(--text-primary)]">
        {totals.turns}
      </div>
    </div>
    <div class="bg-[var(--bg-surface)] px-3 py-2">
      <div class="mc-mono text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">Tokens</div>
      <div class="mc-mono mt-0.5 text-[15px] font-semibold text-[var(--text-primary)]">
        {formatTokens(totals.totalTokens)}
      </div>
    </div>
    <div class="bg-[var(--bg-surface)] px-3 py-2">
      <div class="mc-mono text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">PAYG spend</div>
      <div class="mc-mono mt-0.5 text-[15px] font-semibold text-[var(--text-primary)]">
        {totals.paygSpend !== null ? formatUsd(totals.paygSpend) : '—'}
      </div>
    </div>
  </div>

  <!-- Per-provider breakdown -->
  <div class="max-h-[320px] divide-y divide-[var(--line-muted)] overflow-y-auto">
    {#each cockpit.providers as provider (provider.id)}
      {@const summary = cockpit.getProviderUsageSummary(provider.id, sinceMs)}
      {@const quota = summary.quota}
      {@const hasSubLimits = Boolean(
        quota?.windows.some((w) => w.used_percent !== null || w.used_label || w.limit_label)
      )}
      <div class="space-y-1.5 px-3.5 py-2.5">
        <div class="flex items-center justify-between gap-2">
          <div class="flex min-w-0 items-center gap-2">
            <span class="mc-lamp prov-dot-{provider.accent}"></span>
            <span class="truncate text-[12.5px] font-medium text-[var(--text-primary)]">
              {provider.name}
            </span>
            <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1 py-0 text-[9px] uppercase text-[var(--text-muted)]">
              {summary.billingMode === 'payg'
                ? 'PAYG'
                : summary.billingMode === 'local'
                  ? 'LOCAL'
                  : 'SUB'}
            </span>
          </div>

          <span class="mc-mono shrink-0 text-[11px] text-[var(--text-secondary)]">
            {summary.turns}T · {formatTokens(summary.totalTokens)}
          </span>
        </div>

        {#if summary.billingMode === 'payg'}
          <div class="space-y-1">
            <div class="mc-mono flex items-center justify-between text-[11px]">
              <span class="text-[var(--text-muted)]">
                Spent <strong class="text-[var(--text-primary)]">{formatUsd(summary.spendUsd)}</strong>
              </span>
              {#if summary.creditsRemainingUsd !== null}
                <span class="text-[var(--accent-green)]">
                  {formatUsd(summary.creditsRemainingUsd)} left
                  {#if summary.creditsTotalUsd !== null}
                    <span class="text-[var(--text-muted)]">/ {formatUsd(summary.creditsTotalUsd)}</span>
                  {/if}
                </span>
              {:else}
                <button
                  type="button"
                  class="text-[10.5px] text-[var(--text-muted)] underline underline-offset-2 hover:text-[var(--text-primary)]"
                  onclick={() => {
                    cockpit.usagePopoverOpen = false;
                    cockpit.activeView = 'providers';
                  }}
                >
                  Set credits
                </button>
              {/if}
            </div>
            {#if summary.remainingPercent !== null}
              <div class="h-1 overflow-hidden bg-[var(--track-bg)]">
                <div
                  class="h-full transition-all duration-100 ease-out {creditsBarColor(summary.remainingPercent)}"
                  style="width: {Math.max(3, summary.remainingPercent)}%;"
                ></div>
              </div>
            {/if}
          </div>
        {:else if summary.billingMode === 'subscription' && quota && hasSubLimits}
          <div class="space-y-1">
            <div class="mc-mono flex items-center justify-between text-[10.5px] text-[var(--text-muted)]">
              <span>5h {shortWindowValue(quota.windows[0])}</span>
              <span>Weekly {shortWindowValue(quota.windows[1])}</span>
              <span>Monthly {shortWindowValue(quota.windows[2])}</span>
            </div>
            <div class="grid grid-cols-3 gap-1">
              {#each quota.windows as w (w.kind)}
                <div class="h-[3px] overflow-hidden bg-[var(--track-bg)]">
                  <div
                    class="h-full transition-all duration-100 ease-out {quotaBarColor(w.used_percent)}"
                    style="width: {w.used_percent !== null ? Math.max(4, w.used_percent) : 0}%;"
                  ></div>
                </div>
              {/each}
            </div>
          </div>
        {:else if summary.billingMode === 'local'}
          <div class="mc-mono text-[10.5px] text-[var(--text-muted)]">
            Local inference · no API spend
          </div>
        {:else}
          <div class="mc-mono text-[10.5px] text-[var(--text-muted)]">
            {summary.cacheRate !== null ? `Cache hit ${summary.cacheRate}%` : 'No rate-limit cap reported'}
          </div>
        {/if}
      </div>
    {/each}
  </div>

  <!-- Footer actions -->
  <div class="flex items-center justify-between border-t border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2">
    <button
      type="button"
      class="text-[11.5px] font-medium text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
      onclick={() => {
        cockpit.usagePopoverOpen = false;
        cockpit.activeView = 'providers';
      }}
    >
      Providers &amp; keys
    </button>

    <button
      type="button"
      class="flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)]"
      onclick={() => {
        cockpit.usagePopoverOpen = false;
        cockpit.activeView = 'usage';
      }}
    >
      <span>Full dashboard</span>
      <Icon name="chevron-right" size={11} />
    </button>
  </div>
</div>
