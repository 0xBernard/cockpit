<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { QuotaWindow } from '$lib/types/cockpit';
  import {
    computeCacheHitRate,
    exportUsageCsv,
    formatCacheRate,
    formatDuration,
    formatTokens,
    median,
    shortModelLabel,
    triggerDownload
  } from '$lib/utils/format';
  import Icon from './Icon.svelte';

  type WindowFilter = 'today' | '7d' | '30d' | 'all';
  type RoleFilter = 'all' | 'driver' | 'subagent';

  let windowFilter = $state<WindowFilter>('7d');
  let workspaceFilter = $state<string>('all');
  let roleFilter = $state<RoleFilter>('all');

  let filtered = $derived.by(() => {
    const now = Date.now();
    const startOfToday = new Date(
      new Date().getFullYear(),
      new Date().getMonth(),
      new Date().getDate()
    ).getTime();

    return cockpit.usageEvents.filter((e) => {
      const ts = new Date(e.created_at).getTime();
      if (windowFilter === 'today' && ts < startOfToday) return false;
      if (windowFilter === '7d' && ts < now - 7 * 86_400_000) return false;
      if (windowFilter === '30d' && ts < now - 30 * 86_400_000) return false;

      if (workspaceFilter === 'chat' && e.workspace_id !== null) return false;
      if (
        workspaceFilter !== 'all' &&
        workspaceFilter !== 'chat' &&
        e.workspace_id !== workspaceFilter
      ) {
        return false;
      }

      if (roleFilter !== 'all' && e.role_kind !== roleFilter) return false;
      return true;
    });
  });

  let kpis = $derived.by(() => {
    let driverTurns = 0;
    let subagentCalls = 0;
    let input = 0;
    let output = 0;
    let cacheRead = 0;
    let hasInput = false;
    let hasOutput = false;
    let hasCache = false;
    const latencies: number[] = [];

    for (const e of filtered) {
      if (e.role_kind === 'driver') driverTurns++;
      else subagentCalls++;
      if (e.input_tokens !== null) {
        input += e.input_tokens;
        hasInput = true;
      }
      if (e.output_tokens !== null) {
        output += e.output_tokens;
        hasOutput = true;
      }
      if (e.cache_read_tokens !== null) {
        cacheRead += e.cache_read_tokens;
        hasCache = true;
      }
      if (e.latency_ms !== null) latencies.push(e.latency_ms);
    }

    return {
      driverTurns,
      subagentCalls,
      input: hasInput ? input : null,
      output: hasOutput ? output : null,
      cacheRead: hasCache ? cacheRead : null,
      cacheRate: computeCacheHitRate(hasInput ? input : null, hasCache ? cacheRead : null),
      medianLatency: median(latencies)
    };
  });

  let groupedRows = $derived.by(() => {
    const map = new Map<
      string,
      {
        provider_id: string;
        model_id: string;
        driverTurns: number;
        subagentCalls: number;
        input: number | null;
        output: number | null;
        cacheRead: number | null;
        latencies: number[];
        sources: Set<string>;
      }
    >();

    for (const e of filtered) {
      const key = `${e.provider_id}::${e.model_id}`;
      let row = map.get(key);
      if (!row) {
        row = {
          provider_id: e.provider_id,
          model_id: e.model_id,
          driverTurns: 0,
          subagentCalls: 0,
          input: null,
          output: null,
          cacheRead: null,
          latencies: [],
          sources: new Set()
        };
        map.set(key, row);
      }
      if (e.role_kind === 'driver') row.driverTurns++;
      else row.subagentCalls++;
      if (e.input_tokens !== null) row.input = (row.input ?? 0) + e.input_tokens;
      if (e.output_tokens !== null) row.output = (row.output ?? 0) + e.output_tokens;
      if (e.cache_read_tokens !== null) row.cacheRead = (row.cacheRead ?? 0) + e.cache_read_tokens;
      if (e.latency_ms !== null) row.latencies.push(e.latency_ms);
      row.sources.add(e.usage_source);
    }

    return [...map.values()]
      .map((r) => ({
        ...r,
        cacheRate: computeCacheHitRate(r.input, r.cacheRead),
        medianLatency: median(r.latencies),
        sourceLabel: r.sources.has('exact')
          ? 'exact'
          : r.sources.has('estimated')
            ? '~est'
            : 'n/a'
      }))
      .sort((a, b) => (b.input ?? 0) + (b.output ?? 0) - ((a.input ?? 0) + (a.output ?? 0)));
  });

  function quotaBarColor(pct: number | null): string {
    if (pct === null) return 'bg-[var(--border-strong)]';
    if (pct >= 90) return 'bg-[var(--accent-red)]';
    if (pct >= 75) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

  function formatWindowReading(w: QuotaWindow): string {
    if (w.used_percent !== null) return `${Math.round(w.used_percent)}%`;
    if (w.used_label) return w.used_label;
    return '—';
  }

  function handleExportCsv() {
    triggerDownload(
      `cockpit-usage-${windowFilter}.csv`,
      exportUsageCsv(filtered),
      'text/csv;charset=utf-8'
    );
  }

  function handleExportJson() {
    triggerDownload(
      `cockpit-usage-${windowFilter}.json`,
      JSON.stringify(filtered, null, 2),
      'application/json'
    );
  }
</script>

<div class="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)]">
  <header class="flex h-[50px] shrink-0 items-center justify-between border-b border-[var(--border-subtle)] px-5">
    <div class="flex items-center gap-2">
      {#if cockpit.sidebarCollapsed}
        <button
          type="button"
          class="rounded-md p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
          onclick={() => (cockpit.sidebarCollapsed = false)}
        >
          <Icon name="panel-left" size={16} />
        </button>
      {/if}
      <Icon name="bar-chart" size={16} class="text-[var(--accent-blue)]" />
      <h1 class="text-sm font-semibold text-[var(--text-primary)]">Usage & Limits</h1>
    </div>

    <div class="flex items-center gap-2">
      <button
        type="button"
        class="flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
        disabled={cockpit.checkingQuotas}
        onclick={() => cockpit.refreshQuotas()}
      >
        <Icon name="refresh" size={13} class={cockpit.checkingQuotas ? 'animate-spin' : ''} />
        <span>Check Limits</span>
      </button>
      <button
        type="button"
        class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={handleExportCsv}
      >
        <Icon name="download" size={13} />
        <span>CSV</span>
      </button>
      <button
        type="button"
        class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={handleExportJson}
      >
        <Icon name="download" size={13} />
        <span>JSON</span>
      </button>
    </div>
  </header>

  <div class="flex-1 overflow-y-auto px-5 py-5">
    <div class="mx-auto min-w-0 max-w-[1040px] space-y-5">
      <!-- Provider Rate Limits (5h / Weekly / Monthly) -->
      <section>
        <div class="mb-2.5 flex items-center justify-between">
          <h2 class="text-xs font-semibold uppercase tracking-wider text-[var(--text-muted)]">
            Provider Limits (5h / Weekly / Monthly)
          </h2>
        </div>
        <div class="grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-4">
          {#each cockpit.quotas as quota (quota.provider_id)}
            {@const prov = cockpit.getProvider(quota.provider_id)}
            <div class="min-w-0 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
              <div class="mb-3 flex items-center justify-between gap-2">
                <div class="flex items-center gap-2">
                  <span class="h-2 w-2 rounded-full prov-dot-{prov?.accent ?? 'gemini'}"></span>
                  <span class="text-xs font-semibold text-[var(--text-primary)]">
                    {quota.provider_name}
                  </span>
                </div>
                <span class="font-mono-code text-[0.64rem] text-[var(--text-muted)]">
                  {quota.source}
                </span>
              </div>

              <div class="space-y-2.5">
                {#each quota.windows as w (w.kind)}
                  <div class="space-y-1">
                    <div class="tabular-nums flex items-center justify-between text-[0.7rem]">
                      <span class="text-[var(--text-secondary)]">{w.label}</span>
                      <div class="flex items-center gap-1.5">
                        <span class="font-medium text-[var(--text-primary)]">
                          {formatWindowReading(w)}
                        </span>
                        {#if w.resets_in}
                          <span class="text-[0.64rem] text-[var(--text-muted)]">
                            {w.resets_in}
                          </span>
                        {/if}
                      </div>
                    </div>
                    <div class="h-1.5 overflow-hidden rounded-full bg-[var(--bg-hover)]">
                      <div
                        class="h-full rounded-full transition-all {quotaBarColor(w.used_percent)}"
                        style="width: {w.used_percent !== null ? Math.max(4, w.used_percent) : 0}%;"
                      ></div>
                    </div>
                  </div>
                {/each}
              </div>
            </div>
          {/each}
        </div>
      </section>

      <!-- Filters -->
      <div class="flex flex-wrap items-center justify-between gap-3 pt-1">
        <div class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-xs">
          {#each [
            { id: 'today', label: 'Today' },
            { id: '7d', label: '7d' },
            { id: '30d', label: '30d' },
            { id: 'all', label: 'All' }
          ] as opt (opt.id)}
            <button
              type="button"
              class="rounded-md px-3 py-1 font-medium transition {windowFilter === opt.id
                ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
              onclick={() => (windowFilter = opt.id as WindowFilter)}
            >
              {opt.label}
            </button>
          {/each}
        </div>

        <div class="flex flex-wrap items-center gap-2 text-xs">
          <select
            bind:value={workspaceFilter}
            aria-label="Workspace filter"
            class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
          >
            <option value="all">All projects</option>
            {#each cockpit.workspaces as ws (ws.id)}
              <option value={ws.id}>{ws.name}</option>
            {/each}
            <option value="chat">Chats</option>
          </select>

          <div class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
            {#each ['all', 'driver', 'subagent'] as r (r)}
              <button
                type="button"
                class="rounded-md px-2.5 py-1 capitalize transition {roleFilter === r
                  ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                  : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
                onclick={() => (roleFilter = r as RoleFilter)}
              >
                {r}
              </button>
            {/each}
          </div>
        </div>
      </div>

      <!-- KPI cards -->
      <div class="grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-4">
        <div class="min-w-0 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div class="text-xs text-[var(--text-muted)]">Turns</div>
          <div class="tabular-nums mt-1 flex items-baseline gap-2">
            <span class="text-xl font-semibold text-[var(--text-primary)]">{kpis.driverTurns}</span>
            {#if kpis.subagentCalls > 0}
              <span class="text-xs text-[var(--text-secondary)]">+{kpis.subagentCalls} sub</span>
            {/if}
          </div>
        </div>

        <div class="min-w-0 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div class="text-xs text-[var(--text-muted)]">Input / Output</div>
          <div class="tabular-nums mt-1 text-xl font-semibold text-[var(--text-primary)]">
            {formatTokens(kpis.input)}
            <span class="text-sm font-normal text-[var(--text-muted)]">/ {formatTokens(kpis.output)}</span>
          </div>
        </div>

        <div class="min-w-0 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div class="text-xs text-[var(--text-muted)]">Cache Hit</div>
          <div class="tabular-nums mt-1 flex items-baseline gap-2">
            <span class="text-xl font-semibold {kpis.cacheRate === null ? 'text-[var(--text-primary)]' : 'text-[var(--accent-green)]'}">
              {formatCacheRate(kpis.cacheRate)}
            </span>
            <span class="text-xs text-[var(--text-secondary)]">
              {formatTokens(kpis.cacheRead)}
            </span>
          </div>
        </div>

        <div class="min-w-0 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div class="text-xs text-[var(--text-muted)]">Median Latency</div>
          <div class="tabular-nums mt-1 text-xl font-semibold text-[var(--text-primary)]">
            {formatDuration(kpis.medianLatency)}
          </div>
        </div>
      </div>

      <!-- Provider -> Model Table -->
      <div class="min-w-0 overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div class="overflow-x-auto">
          <table class="w-full border-collapse text-left text-xs">
            <thead>
              <tr class="border-b border-[var(--border-subtle)] bg-[var(--bg-code-header)] text-[0.68rem] uppercase tracking-wider text-[var(--text-muted)]">
                <th class="px-4 py-2.5 font-semibold">Model</th>
                <th class="px-3 py-2.5 text-right font-semibold">Turns</th>
                <th class="px-3 py-2.5 text-right font-semibold">Sub</th>
                <th class="px-3 py-2.5 text-right font-semibold">In</th>
                <th class="px-3 py-2.5 text-right font-semibold">Out</th>
                <th class="px-3 py-2.5 text-right font-semibold">Cached</th>
                <th class="px-3 py-2.5 text-right font-semibold">Cache %</th>
                <th class="px-3 py-2.5 text-right font-semibold">Median</th>
                <th class="px-4 py-2.5 text-right font-semibold">Source</th>
              </tr>
            </thead>
            <tbody class="tabular-nums divide-y divide-[var(--border-subtle)]">
              {#if groupedRows.length === 0}
                <tr>
                  <td colspan="9" class="px-4 py-10 text-center text-[var(--text-muted)]">No turns recorded yet. Rows appear here once you or a subagent run one.</td>
                </tr>
              {:else}
                {#each groupedRows as row (`${row.provider_id}-${row.model_id}`)}
                  {@const prov = cockpit.getProvider(row.provider_id)}
                  {@const mod = cockpit.getModel(row.provider_id, row.model_id)}
                  <tr class="hover:bg-[var(--bg-hover)]">
                    <td class="px-4 py-2.5">
                      <div class="flex items-center gap-2">
                        <span class="h-2 w-2 rounded-full prov-dot-{prov?.accent ?? 'gemini'}"></span>
                        <div>
                          <div class="font-medium text-[var(--text-primary)]">
                            {mod?.display_name ?? shortModelLabel(row.model_id)}
                          </div>
                          <div class="text-[0.68rem] text-[var(--text-muted)]">
                            {prov?.name ?? row.provider_id}
                          </div>
                        </div>
                      </div>
                    </td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-primary)]">{row.driverTurns}</td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-secondary)]">{row.subagentCalls}</td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-primary)]">{formatTokens(row.input)}</td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-primary)]">{formatTokens(row.output)}</td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-secondary)]">{formatTokens(row.cacheRead)}</td>
                    <td class="px-3 py-2.5 text-right font-medium {row.cacheRate !== null && row.cacheRate >= 50 ? 'text-[var(--accent-green)]' : 'text-[var(--text-muted)]'}">
                      {formatCacheRate(row.cacheRate)}
                    </td>
                    <td class="px-3 py-2.5 text-right text-[var(--text-secondary)]">
                      {formatDuration(row.medianLatency)}
                    </td>
                    <td class="px-4 py-2.5 text-right">
                      <span class="rounded bg-[var(--bg-hover)] px-1.5 py-0.5 text-[0.65rem] text-[var(--text-muted)]">
                        {row.sourceLabel}
                      </span>
                    </td>
                  </tr>
                {/each}
              {/if}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  </div>
</div>
