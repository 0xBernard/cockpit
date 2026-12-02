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
    quickHashHex,
    shortModelLabel,
    triggerDownload
  } from '$lib/utils/format';
  import CornerTicks from './CornerTicks.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';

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

  let usageChecksum = $derived(
    quickHashHex(
      `usage:${windowFilter}:${workspaceFilter}:${roleFilter}:${filtered.length}:${kpis.input ?? 0}:${kpis.output ?? 0}`
    )
      .slice(0, 4)
      .toUpperCase()
  );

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
  <!-- 44px Annunciator Strip -->
  <header class="flex h-11 shrink-0 items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-sidebar)]">
    <div class="flex min-w-0 items-stretch">
      {#if cockpit.sidebarCollapsed}
        <button
          type="button"
          class="flex h-full shrink-0 items-center justify-center border-r border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Expand sidebar (Ctrl+B)"
          aria-label="Expand sidebar"
          onclick={() => (cockpit.sidebarCollapsed = false)}
        >
          <Icon name="panel-left" size={15} />
        </button>
      {/if}
      <div class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-3 sm:flex">
        <WormWordmark width={76} class="text-[var(--nasa-red)]" />
      </div>
      <div class="flex items-center gap-2 px-4">
        <span class="mc-label text-[var(--text-muted)]">TELEMETRY</span>
        <span class="mc-mono text-[11px] text-[var(--text-muted)]">·</span>
        <h1 class="nasa-title text-[14.5px] text-[var(--text-primary)]">Usage &amp; limits</h1>
      </div>
    </div>

    <div class="flex shrink-0 items-stretch">
      <div class="mc-mono hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[10.5px] uppercase tracking-[0.04em] text-[var(--text-secondary)] md:flex">
        <span class="text-[var(--text-muted)]">EVENTS</span>
        <span class="font-semibold text-[var(--text-primary)]">{filtered.length}</span>
      </div>

      <div class="mc-mono hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[10.5px] uppercase text-[var(--text-secondary)] sm:flex">
        <span
          class="mc-lamp {cockpit.healthyProviderCount > 0
            ? 'bg-[var(--accent-green)]'
            : 'bg-[var(--accent-amber)]'}"
        ></span>
        <span>{cockpit.healthyProviderCount}/{cockpit.providers.length}</span>
      </div>

      <button
        type="button"
        class="mc-label flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[10px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
        disabled={cockpit.checkingQuotas}
        onclick={() => cockpit.refreshQuotas()}
      >
        <Icon name="refresh" size={12} class={cockpit.checkingQuotas ? 'animate-spin' : ''} />
        <span>CHECK LIMITS</span>
      </button>

      <button
        type="button"
        class="mc-label flex h-full items-center gap-1 border-l border-[var(--line)] px-3 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={handleExportCsv}
      >
        <Icon name="download" size={12} />
        <span>CSV</span>
      </button>

      <button
        type="button"
        class="mc-label flex h-full items-center gap-1 border-l border-[var(--line)] px-3 text-[10px] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={handleExportJson}
      >
        <Icon name="download" size={12} />
        <span>JSON</span>
      </button>
    </div>
  </header>

  <div class="nasa-grid-canvas relative min-h-0 flex-1 overflow-hidden">
    <CornerTicks inset={10} size={11} />

    <div class="relative z-10 h-full overflow-y-auto px-6 py-6 nasa-manual-pad">
      <!-- 12-col console grid with 24px gutters -->
      <div class="mx-auto grid min-w-0 max-w-[1280px] grid-cols-12 gap-6">
        <!-- FIG. 01 — PROVIDER QUOTAS -->
        <section class="col-span-12 space-y-4">
          <FigurePlate
            fig="FIG. 01"
            title="PROVIDER QUOTAS"
            meta="5H · WEEKLY · MONTHLY"
            code="CKPT-002/01"
            class="bg-[var(--bg-canvas)] px-2"
          />

          <div class="grid min-w-0 grid-cols-12 gap-6">
            {#each cockpit.quotas as quota, idx (quota.provider_id)}
              {@const prov = cockpit.getProvider(quota.provider_id)}
              <div
                class="col-span-12 min-w-0 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4 sm:col-span-6 xl:col-span-3"
              >
                <div class="mb-3 flex items-center justify-between gap-2 border-b border-[var(--line)] pb-2">
                  <div class="flex items-center gap-2">
                    <span class="mc-lamp prov-dot-{prov?.accent ?? 'gemini'}"></span>
                    <span class="nasa-title text-[14px] text-[var(--text-primary)]">
                      {quota.provider_name}
                    </span>
                  </div>
                  <span class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">
                    {quota.source} · 01{String.fromCharCode(65 + idx)}
                  </span>
                </div>

                <div class="space-y-3">
                  {#each quota.windows as w (w.kind)}
                    <div class="space-y-1">
                      <div class="mc-mono flex items-center justify-between text-[11px]">
                        <span class="uppercase text-[var(--text-secondary)]">{w.label}</span>
                        <div class="flex items-center gap-1.5">
                          <span class="font-semibold text-[var(--text-primary)]">
                            {formatWindowReading(w)}
                          </span>
                          {#if w.resets_in}
                            <span class="text-[10px] text-[var(--text-muted)]">
                              · {w.resets_in}
                            </span>
                          {/if}
                        </div>
                      </div>
                      <div class="h-1 overflow-hidden bg-[var(--track-bg)]">
                        <div
                          class="h-full transition-all duration-100 ease-out {quotaBarColor(w.used_percent)}"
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

        <!-- FIG. 02 — TURN TELEMETRY -->
        <section class="col-span-12 space-y-4">
          <FigurePlate fig="FIG. 02" title="TURN TELEMETRY" code="CKPT-002/02" class="bg-[var(--bg-canvas)] px-2">
            {#snippet right()}
              <div class="flex flex-wrap items-center gap-2">
                <div class="flex items-center rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] divide-x divide-[var(--line)]">
                  {#each [
                    { id: 'today', label: 'TODAY' },
                    { id: '7d', label: '7D' },
                    { id: '30d', label: '30D' },
                    { id: 'all', label: 'ALL' }
                  ] as opt (opt.id)}
                    <button
                      type="button"
                      class="mc-label px-2 py-0.5 text-[9.5px] transition-colors duration-100 ease-out {windowFilter === opt.id
                        ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
                        : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
                      onclick={() => (windowFilter = opt.id as WindowFilter)}
                    >
                      {opt.label}
                    </button>
                  {/each}
                </div>

                <select
                  bind:value={workspaceFilter}
                  aria-label="Workspace filter"
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-0.5 text-[10px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                >
                  <option value="all">ALL PROJECTS</option>
                  {#each cockpit.workspaces as ws (ws.id)}
                    <option value={ws.id}>{ws.name}</option>
                  {/each}
                  <option value="chat">CHATS</option>
                </select>

                <div class="flex items-center rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] divide-x divide-[var(--line)]">
                  {#each ['all', 'driver', 'subagent'] as r (r)}
                    <button
                      type="button"
                      class="mc-label px-2 py-0.5 text-[9.5px] transition-colors duration-100 ease-out {roleFilter === r
                        ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                        : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
                      onclick={() => (roleFilter = r as RoleFilter)}
                    >
                      {r}
                    </button>
                  {/each}
                </div>
              </div>
            {/snippet}
          </FigurePlate>

          <!-- 1px hairline-divided metric readout bay -->
          <div
            class="grid min-w-0 grid-cols-12 gap-px rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--line)]"
          >
            <div class="col-span-12 bg-[var(--bg-surface)] p-4 sm:col-span-6 lg:col-span-3">
              <div class="mc-label text-[var(--text-muted)]">TURNS</div>
              <div class="mt-2 flex items-baseline gap-2">
                <span class="mc-metric text-[var(--text-primary)]">{kpis.driverTurns}</span>
                {#if kpis.subagentCalls > 0}
                  <span class="mc-mono text-[12px] text-[var(--text-secondary)]">
                    +{kpis.subagentCalls} SUB
                  </span>
                {/if}
              </div>
            </div>

            <div class="col-span-12 bg-[var(--bg-surface)] p-4 sm:col-span-6 lg:col-span-3">
              <div class="mc-label text-[var(--text-muted)]">INPUT · OUTPUT</div>
              <div class="mt-2 flex items-baseline gap-1.5">
                <span class="mc-metric text-[var(--text-primary)]">{formatTokens(kpis.input)}</span>
                <span class="mc-mono text-[14px] text-[var(--text-muted)]">
                  · {formatTokens(kpis.output)}
                </span>
              </div>
            </div>

            <div class="col-span-12 bg-[var(--bg-surface)] p-4 sm:col-span-6 lg:col-span-3">
              <div class="mc-label text-[var(--text-muted)]">CACHE HIT</div>
              <div class="mt-2 flex items-baseline gap-2">
                <span
                  class="mc-metric {kpis.cacheRate === null
                    ? 'text-[var(--text-primary)]'
                    : 'text-[var(--accent-green)]'}"
                >
                  {formatCacheRate(kpis.cacheRate)}
                </span>
                <span class="mc-mono text-[12px] text-[var(--text-secondary)]">
                  {formatTokens(kpis.cacheRead)}
                </span>
              </div>
            </div>

            <div class="col-span-12 bg-[var(--bg-surface)] p-4 sm:col-span-6 lg:col-span-3">
              <div class="mc-label text-[var(--text-muted)]">MEDIAN LATENCY</div>
              <div class="mt-2">
                <span class="mc-metric text-[var(--text-primary)]">
                  {formatDuration(kpis.medianLatency)}
                </span>
              </div>
            </div>
          </div>
        </section>

        <!-- FIG. 03 — MODEL LEDGER -->
        <section class="col-span-12 space-y-3">
          <FigurePlate
            fig="FIG. 03"
            title="MODEL LEDGER"
            meta={`${groupedRows.length} ${groupedRows.length === 1 ? 'MODEL' : 'MODELS'}`}
            code="CKPT-002/03"
            class="bg-[var(--bg-canvas)] px-2"
          />

          <div class="min-w-0 overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
            <div class="overflow-x-auto">
              <table class="w-full border-collapse text-left text-xs">
                <thead>
                  <tr class="border-b border-[var(--border-strong)] bg-[var(--bg-code-header)] text-[var(--text-muted)]">
                    <th class="mc-label px-4 py-2.5">MODEL</th>
                    <th class="mc-label px-3 py-2.5 text-right">TURNS</th>
                    <th class="mc-label px-3 py-2.5 text-right">SUB</th>
                    <th class="mc-label px-3 py-2.5 text-right">IN</th>
                    <th class="mc-label px-3 py-2.5 text-right">OUT</th>
                    <th class="mc-label px-3 py-2.5 text-right">CACHED</th>
                    <th class="mc-label px-3 py-2.5 text-right">CACHE %</th>
                    <th class="mc-label px-3 py-2.5 text-right">MEDIAN</th>
                    <th class="mc-label px-4 py-2.5 text-right">SOURCE</th>
                  </tr>
                </thead>
                <tbody class="mc-mono divide-y divide-[var(--line-muted)]">
                  {#if groupedRows.length === 0}
                    <tr>
                      <td
                        colspan="9"
                        class="px-4 py-8 text-center text-[10.5px] uppercase tracking-[0.08em] text-[var(--text-muted)]"
                      >
                        <span class="font-semibold text-[var(--text-secondary)]">FIG. 00 — NO SIGNAL</span>
                        <span class="mx-2">·</span>
                        <span>NO TELEMETRY RECORDED</span>
                      </td>
                    </tr>
                  {:else}
                    {#each groupedRows as row (`${row.provider_id}-${row.model_id}`)}
                      {@const prov = cockpit.getProvider(row.provider_id)}
                      {@const mod = cockpit.getModel(row.provider_id, row.model_id)}
                      <tr class="transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]">
                        <td class="px-4 py-2.5 font-sans">
                          <div class="flex items-center gap-2">
                            <span class="mc-lamp prov-dot-{prov?.accent ?? 'gemini'}"></span>
                            <div>
                              <div class="nasa-title text-[13px] text-[var(--text-primary)]">
                                {mod?.display_name ?? shortModelLabel(row.model_id)}
                              </div>
                              <div class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">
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
                        <td
                          class="px-3 py-2.5 text-right font-semibold {row.cacheRate !== null && row.cacheRate >= 50
                            ? 'text-[var(--accent-green)]'
                            : 'text-[var(--text-muted)]'}"
                        >
                          {formatCacheRate(row.cacheRate)}
                        </td>
                        <td class="px-3 py-2.5 text-right text-[var(--text-secondary)]">
                          {formatDuration(row.medianLatency)}
                        </td>
                        <td class="px-4 py-2.5 text-right">
                          <span
                            class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-muted)]"
                          >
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
        </section>
      </div>
    </div>
  </div>

  <!-- Bottom checksum / folio footer -->
  <footer
    class="mc-mono flex shrink-0 items-center justify-between border-t border-[var(--border-strong)] bg-[var(--bg-sidebar)] px-6 py-1.5 text-[10px] uppercase tracking-[0.06em] text-[var(--text-muted)]"
  >
    <span>DWG NO. CKPT-002 · REV C · WINDOW {windowFilter}</span>
    <span class="text-[var(--text-secondary)]">FOLIO 002 · CKSM {usageChecksum}</span>
  </footer>
</div>
