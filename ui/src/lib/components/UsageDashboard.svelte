<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type { UnavailableTelemetryPolicy } from '$lib/types/cockpit';
  import GoUsage from './GoUsage.svelte';
  import AccountUsage from './AccountUsage.svelte';
  import {
    computeCacheHitRate,
    exportMilestoneUsageCsv,
    exportUsageCsv,
    formatCacheRate,
    formatDuration,
    formatTokens,
    formatUsd,
    median,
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

  // Milestone filters & creation
  let msProviderFilter = $state('');
  let msModelFilter = $state('');
  let msRoleFilter = $state('');
  let msStageFilter = $state('');
  let msStatusFilter = $state('');
  let msIncludeRetries = $state(true);
  let creatingMilestone = $state(false);
  let newMilestoneTitle = $state('');
  let newMilestoneMaxTokens = $state('');
  let newMilestoneMaxCost = $state('');
  let newMilestoneMaxElapsed = $state('');

  // Budget edit & extension form
  let editingBudget = $state(false);
  let editMaxTokens = $state('');
  let editMaxCost = $state('');
  let editMaxElapsed = $state('');
  let editWarnPct = $state(80);
  let editStopPct = $state(100);
  let editTelemetryPolicy = $state<UnavailableTelemetryPolicy>('allow_with_warning');
  let extAddTokens = $state('');
  let extAddCost = $state('');
  let extAddElapsed = $state('');
  let extReason = $state('');

  onMount(() => {
    cockpit.checkUsageAge();
    if (cockpit.isDesktop) {
      void cockpit.refreshMilestones().then(() => {
        if (cockpit.selectedMilestoneId) {
          void reloadMilestone();
        }
      });
    }
  });

  function currentMilestoneFilter() {
    return {
      provider_id: msProviderFilter.trim() || undefined,
      model_id: msModelFilter.trim() || undefined,
      role_name: msRoleFilter.trim() || undefined,
      stage: msStageFilter.trim() || undefined,
      attempt_status: msStatusFilter || undefined,
      include_retries: msIncludeRetries
    };
  }

  async function reloadMilestone() {
    if (!cockpit.selectedMilestoneId) return;
    await cockpit.loadMilestoneDetails(cockpit.selectedMilestoneId, currentMilestoneFilter());
  }

  function openBudgetEditor() {
    const b = cockpit.milestoneBudget;
    editMaxTokens = b?.max_tokens != null ? String(b.max_tokens) : '';
    editMaxCost = b?.max_cost_usd != null ? String(b.max_cost_usd) : '';
    editMaxElapsed = b?.max_elapsed_secs != null ? String(b.max_elapsed_secs) : '';
    editWarnPct = b?.warning_threshold_pct ?? 80;
    editStopPct = b?.stop_threshold_pct ?? 100;
    editTelemetryPolicy = b?.unavailable_telemetry_policy ?? 'allow_with_warning';
    editingBudget = true;
  }

  function parseOptNum(raw: string): number | null {
    const t = raw.trim();
    if (!t) return null;
    const n = Number(t);
    return Number.isFinite(n) && n >= 0 ? n : null;
  }

  async function submitCreateMilestone(e: SubmitEvent) {
    e.preventDefault();
    const title = newMilestoneTitle.trim();
    if (!title) return;
    const maxTokens = parseOptNum(newMilestoneMaxTokens);
    const maxCost = parseOptNum(newMilestoneMaxCost);
    const maxElapsed = parseOptNum(newMilestoneMaxElapsed);
    const hasBudget = maxTokens !== null || maxCost !== null || maxElapsed !== null;
    const created = await cockpit.createMilestone({
      title,
      workspace_id: cockpit.activeWorkspace?.id ?? null,
      root_session_id: cockpit.activeSession?.id || null,
      budget: hasBudget
        ? {
            max_tokens: maxTokens !== null ? Math.floor(maxTokens) : null,
            max_cost_usd: maxCost,
            max_elapsed_secs: maxElapsed !== null ? Math.floor(maxElapsed) : null,
            warning_threshold_pct: cockpit.budgetDefaults.warning_threshold_pct,
            stop_threshold_pct: cockpit.budgetDefaults.stop_threshold_pct,
            unavailable_telemetry_policy: cockpit.budgetDefaults.unavailable_telemetry_policy
          }
        : undefined
    });
    if (created) {
      newMilestoneTitle = '';
      newMilestoneMaxTokens = '';
      newMilestoneMaxCost = '';
      newMilestoneMaxElapsed = '';
      creatingMilestone = false;
    }
  }

  async function saveMilestoneBudget(e: SubmitEvent) {
    e.preventDefault();
    if (!cockpit.selectedMilestoneId) return;
    const t = parseOptNum(editMaxTokens);
    const c = parseOptNum(editMaxCost);
    const s = parseOptNum(editMaxElapsed);
    await cockpit.updateMilestoneBudget(cockpit.selectedMilestoneId, {
      max_tokens: t !== null ? Math.floor(t) : null,
      max_cost_usd: c,
      max_elapsed_secs: s !== null ? Math.floor(s) : null,
      warning_threshold_pct: editWarnPct,
      stop_threshold_pct: editStopPct,
      unavailable_telemetry_policy: editTelemetryPolicy
    });
    editingBudget = false;
  }

  async function submitExtensionRequest(e: SubmitEvent) {
    e.preventDefault();
    if (!cockpit.selectedMilestoneId) return;
    const t = parseOptNum(extAddTokens);
    const c = parseOptNum(extAddCost);
    const s = parseOptNum(extAddElapsed);
    await cockpit.requestBudgetExtension(cockpit.selectedMilestoneId, {
      requested_add_tokens: t !== null ? Math.floor(t) : null,
      requested_add_cost_usd: c,
      requested_add_elapsed_secs: s !== null ? Math.floor(s) : null,
      reason: extReason.trim() || null
    });
    extAddTokens = '';
    extAddCost = '';
    extAddElapsed = '';
    extReason = '';
  }

  async function handleExportMilestone(format: 'csv' | 'json') {
    const id = cockpit.selectedMilestoneId;
    if (!id) return;
    try {
      const content = await transport.downloadMilestoneUsage(id, format, currentMilestoneFilter());
      triggerDownload(
        `cockpit-milestone-${id}.${format}`,
        content,
        format === 'csv' ? 'text/csv;charset=utf-8' : 'application/json'
      );
    } catch {
      const report = cockpit.milestoneUsageReport;
      if (!report) return;
      triggerDownload(
        `cockpit-milestone-${id}.${format}`,
        format === 'csv' ? exportMilestoneUsageCsv(report) : JSON.stringify(report, null, 2),
        format === 'csv' ? 'text/csv;charset=utf-8' : 'application/json'
      );
    }
  }

  function usagePct(used: number, max: number | null | undefined): number {
    if (!max || max <= 0) return 0;
    return Math.min(100, Math.round((used / max) * 100));
  }

  function barTone(pct: number, exhausted: boolean): string {
    if (exhausted || pct >= 100) return 'bg-[var(--accent-red)]';
    if (pct >= 80) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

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

  function creditsBarColor(remainingPct: number | null): string {
    if (remainingPct === null) return 'bg-[var(--border-strong)]';
    if (remainingPct <= 10) return 'bg-[var(--accent-red)]';
    if (remainingPct <= 25) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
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
        <div class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-3 sm:flex">
          <WormWordmark width={68} class="text-[var(--nasa-red)]" />
        </div>
      {/if}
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

      <button
        type="button"
        class="flex h-full items-center justify-center border-l border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Back to chat (Esc)"
        aria-label="Close Usage"
        onclick={() => (cockpit.activeView = 'chat')}
      >
        <Icon name="x" size={15} />
      </button>
    </div>
  </header>

  <div class="nasa-grid-canvas relative min-h-0 flex-1 overflow-hidden">
    <CornerTicks inset={10} size={11} />

    <div class="relative z-10 h-full overflow-y-auto px-6 py-6 nasa-manual-pad">
      <!-- 12-col console grid with 24px gutters -->
      <div class="mx-auto grid min-w-0 max-w-[1280px] grid-cols-12 gap-6">
        <!-- Provider Quotas & PAYG Credits -->
        <section class="col-span-12 space-y-4">
          <FigurePlate
            title="Provider limits & credits"
            meta="SUBSCRIPTIONS · PAYG SPEND"
            class="bg-[var(--bg-canvas)] px-2"
          />

          <div class="grid min-w-0 grid-cols-12 gap-6">
            <GoUsage />
            {#each cockpit.limitSummaries() as { provider: prov, summary, showChatGptUsage } (prov.id)}
              {@const quota = summary.quota}
              <div
                class="col-span-12 min-w-0 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4 sm:col-span-6 xl:col-span-3"
              >
                <div class="mb-3 flex items-center justify-between gap-2 border-b border-[var(--line)] pb-2">
                  <div class="flex min-w-0 items-center gap-2">
                    <span class="mc-lamp prov-dot-{prov.accent}"></span>
                    <span class="nasa-title truncate text-[14px] text-[var(--text-primary)]">
                      {prov.name}
                    </span>
                  </div>
                  <span class="mc-mono shrink-0 text-[10px] uppercase text-[var(--text-muted)]">
                    {summary.billingMode === 'payg'
                      ? summary.isLiveCredits
                        ? 'LIVE PAYG'
                        : 'PAYG'
                      : summary.billingMode === 'local'
                        ? 'LOCAL'
                        : (quota?.source ?? prov.transport)}
                  </span>
                </div>

                {#if summary.billingMode === 'payg'}
                  <div class="space-y-3">
                    <div class="grid grid-cols-2 gap-2">
                      <div>
                        <div class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">Spent</div>
                        <div class="mc-mono mt-0.5 text-[16px] font-semibold text-[var(--text-primary)]">
                          {formatUsd(summary.spendUsd)}
                        </div>
                      </div>
                      <div class="text-right">
                        <div class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">Credits left</div>
                        <div
                          class="mc-mono mt-0.5 text-[16px] font-semibold {summary.creditsRemainingUsd !== null
                            ? 'text-[var(--accent-green)]'
                            : 'text-[var(--text-muted)]'}"
                        >
                          {formatUsd(summary.creditsRemainingUsd)}
                        </div>
                      </div>
                    </div>

                    <div class="space-y-1">
                      <div class="mc-mono flex items-center justify-between text-[10.5px] text-[var(--text-muted)]">
                        <span>
                          {summary.creditsTotalUsd !== null
                            ? `Budget ${formatUsd(summary.creditsTotalUsd)}`
                            : 'No balance set'}
                        </span>
                        <span>{summary.turns}T · {formatTokens(summary.totalTokens)}</span>
                      </div>
                      <div class="h-1 overflow-hidden bg-[var(--track-bg)]">
                        <div
                          class="h-full transition-all duration-100 ease-out {creditsBarColor(summary.remainingPercent)}"
                          style="width: {summary.remainingPercent !== null ? summary.remainingPercent : 0}%;"
                        ></div>
                      </div>
                    </div>
                  </div>
                {:else if summary.billingMode === 'local'}
                  <div class="space-y-2.5">
                    <div class="mc-mono text-[11px] text-[var(--text-secondary)]">
                      Local inference · no rate limits or API spend
                    </div>
                    <div class="mc-mono flex items-center justify-between border-t border-[var(--line-muted)] pt-2 text-[11px] text-[var(--text-muted)]">
                      <span>Turns</span>
                      <span class="font-semibold text-[var(--text-primary)]">
                        {summary.turns} · {formatTokens(summary.totalTokens)}
                      </span>
                    </div>
                  </div>
                {:else}
                  <div class="space-y-3">
                    <AccountUsage {quota} {showChatGptUsage} />
                    <div class="mc-mono flex items-center justify-between border-t border-[var(--line-muted)] pt-1.5 text-[10.5px] text-[var(--text-muted)]">
                      <span>Cockpit usage</span>
                      <span>{summary.turns}T · {formatTokens(summary.totalTokens)}</span>
                    </div>
                  </div>
                {/if}
              </div>
            {/each}
          </div>
        </section>

        <!-- Milestones, Usage Breakdown & Budgets -->
        <section class="col-span-12 space-y-4">
          <FigurePlate
            title="Milestones & execution budgets"
            meta={cockpit.selectedMilestoneId ? `${cockpit.milestones.length} milestones` : 'NO MILESTONE'}
            class="bg-[var(--bg-canvas)] px-2"
          >
            {#snippet right()}
              <div class="flex flex-wrap items-center gap-2">
                <select
                  aria-label="Select milestone"
                  bind:value={cockpit.selectedMilestoneId}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-0.5 text-[10.5px] text-[var(--text-primary)] outline-none"
                >
                  <option value="">Select milestone</option>
                  {#each cockpit.milestones as ms (ms.id)}
                    <option value={ms.id}>{ms.title} ({ms.status})</option>
                  {/each}
                </select>
                <button
                  type="button"
                  onclick={() => (creatingMilestone = !creatingMilestone)}
                  class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-0.5 text-[9.5px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                >
                  {creatingMilestone ? 'CANCEL' : '+ MILESTONE'}
                </button>
                {#if cockpit.selectedMilestoneId}
                  <button
                    type="button"
                    onclick={() => void handleExportMilestone('csv')}
                    class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[9.5px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  >
                    MS CSV
                  </button>
                  <button
                    type="button"
                    onclick={() => void handleExportMilestone('json')}
                    class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[9.5px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  >
                    MS JSON
                  </button>
                {/if}
              </div>
            {/snippet}
          </FigurePlate>

          {#if creatingMilestone}
            <form
              onsubmit={submitCreateMilestone}
              class="grid grid-cols-1 gap-3 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4 text-xs sm:grid-cols-4"
            >
              <label class="sm:col-span-2">
                <span class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">MILESTONE TITLE</span>
                <input
                  type="text"
                  required
                  bind:value={newMilestoneTitle}
                  placeholder="e.g. Wave 3 UI Implementation"
                  class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[var(--text-primary)]"
                />
              </label>
              <label>
                <span class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">MAX TOKENS</span>
                <input
                  type="number"
                  min="1"
                  bind:value={newMilestoneMaxTokens}
                  placeholder="Optional"
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[var(--text-primary)]"
                />
              </label>
              <label>
                <span class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">MAX COST ($)</span>
                <input
                  type="number"
                  step="0.01"
                  min="0"
                  bind:value={newMilestoneMaxCost}
                  placeholder="Optional"
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[var(--text-primary)]"
                />
              </label>
              <label>
                <span class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]">MAX ELAPSED (S)</span>
                <input
                  type="number"
                  min="1"
                  bind:value={newMilestoneMaxElapsed}
                  placeholder="Optional"
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[var(--text-primary)]"
                />
              </label>
              <div class="flex items-end sm:col-span-3">
                <button
                  type="submit"
                  class="rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3.5 py-1.5 font-semibold text-[var(--btn-primary-text)]"
                >
                  Create milestone
                </button>
              </div>
            </form>
          {/if}

          {#if cockpit.selectedMilestoneId}
            {@const report = cockpit.milestoneUsageReport}
            {@const budget = cockpit.milestoneBudget}

            <!-- Budget Card & Extension Approval -->
            {#if budget}
              <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4 text-xs space-y-3">
                <div class="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--line)] pb-2">
                  <div class="flex flex-wrap items-center gap-2">
                    <span class="mc-label text-[10.5px] text-[var(--text-primary)]">EXECUTION BUDGET</span>
                    {#if budget.exhausted}
                      <span class="mc-mono rounded border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent-red)]">
                        EXHAUSTED
                      </span>
                    {:else if budget.warning_emitted}
                      <span class="mc-mono rounded border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent-amber-badge)]">
                        WARNING THRESHOLD
                      </span>
                    {/if}
                    {#if budget.missing_telemetry_count > 0}
                      <span class="mc-mono rounded border border-[var(--accent-amber-border)] px-1.5 py-0.5 text-[10px] text-[var(--accent-amber-badge)]">
                        {budget.missing_telemetry_count} MISSING TELEMETRY ({budget.unavailable_telemetry_policy})
                      </span>
                    {/if}
                  </div>
                  <button
                    type="button"
                    onclick={openBudgetEditor}
                    class="mc-label rounded border border-[var(--line)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  >
                    EDIT BUDGET
                  </button>
                </div>

                {#if editingBudget}
                  <form onsubmit={saveMilestoneBudget} class="grid grid-cols-2 gap-3 rounded border border-[var(--line)] bg-[var(--bg-canvas)] p-3 sm:grid-cols-3">
                    <label>Max tokens
                      <input type="number" min="0" bind:value={editMaxTokens} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1" />
                    </label>
                    <label>Max cost ($)
                      <input type="number" step="0.01" min="0" bind:value={editMaxCost} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1" />
                    </label>
                    <label>Max elapsed (s)
                      <input type="number" min="0" bind:value={editMaxElapsed} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1" />
                    </label>
                    <label>Warn (%)
                      <input type="number" min="1" max="100" bind:value={editWarnPct} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1" />
                    </label>
                    <label>Stop (%)
                      <input type="number" min="1" max="100" bind:value={editStopPct} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1" />
                    </label>
                    <label>Missing telemetry
                      <select bind:value={editTelemetryPolicy} class="mc-mono mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1">
                        <option value="allow_with_warning">allow_with_warning</option>
                        <option value="estimate_conservative">estimate_conservative</option>
                        <option value="block">block</option>
                      </select>
                    </label>
                    <div class="col-span-2 flex gap-2 sm:col-span-3">
                      <button type="submit" class="rounded bg-[var(--btn-primary-bg)] px-3 py-1 font-semibold text-[var(--btn-primary-text)]">Save budget</button>
                      <button type="button" onclick={() => (editingBudget = false)} class="rounded border border-[var(--line)] px-3 py-1">Cancel</button>
                    </div>
                  </form>
                {/if}

                <div class="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
                  <!-- Tokens bar -->
                  <div class="space-y-1">
                    <div class="mc-mono flex justify-between text-[10.5px]">
                      <span class="text-[var(--text-muted)]">TOKENS (SPENT + RESV)</span>
                      <span>
                        {formatTokens(budget.spent_tokens + budget.active_reserved_tokens)}
                        {budget.max_tokens ? ` / ${formatTokens(budget.max_tokens)}` : ' / ∞'}
                      </span>
                    </div>
                    <div class="h-1.5 overflow-hidden bg-[var(--track-bg)]">
                      <div
                        class="h-full {barTone(usagePct(budget.spent_tokens + budget.active_reserved_tokens, budget.max_tokens), budget.exhausted)}"
                        style="width: {usagePct(budget.spent_tokens + budget.active_reserved_tokens, budget.max_tokens)}%;"
                      ></div>
                    </div>
                  </div>

                  <!-- Cost bar -->
                  <div class="space-y-1">
                    <div class="mc-mono flex justify-between text-[10.5px]">
                      <span class="text-[var(--text-muted)]">COST (SPENT + RESV)</span>
                      <span>
                        {formatUsd(budget.spent_cost_usd + budget.active_reserved_cost_usd)}
                        {budget.max_cost_usd != null ? ` / ${formatUsd(budget.max_cost_usd)}` : ' / ∞'}
                      </span>
                    </div>
                    <div class="h-1.5 overflow-hidden bg-[var(--track-bg)]">
                      <div
                        class="h-full {barTone(usagePct(budget.spent_cost_usd + budget.active_reserved_cost_usd, budget.max_cost_usd), budget.exhausted)}"
                        style="width: {usagePct(budget.spent_cost_usd + budget.active_reserved_cost_usd, budget.max_cost_usd)}%;"
                      ></div>
                    </div>
                  </div>

                  <!-- Elapsed bar -->
                  <div class="space-y-1">
                    <div class="mc-mono flex justify-between text-[10.5px]">
                      <span class="text-[var(--text-muted)]">ELAPSED TIME</span>
                      <span>
                        {formatDuration(budget.elapsed_secs * 1000)}
                        {budget.max_elapsed_secs ? ` / ${formatDuration(budget.max_elapsed_secs * 1000)}` : ' / ∞'}
                      </span>
                    </div>
                    <div class="h-1.5 overflow-hidden bg-[var(--track-bg)]">
                      <div
                        class="h-full {barTone(usagePct(budget.elapsed_secs, budget.max_elapsed_secs), budget.exhausted)}"
                        style="width: {usagePct(budget.elapsed_secs, budget.max_elapsed_secs)}%;"
                      ></div>
                    </div>
                  </div>

                  <!-- Active Reservations -->
                  <div class="space-y-1">
                    <div class="mc-mono flex justify-between text-[10.5px]">
                      <span class="text-[var(--text-muted)]">ACTIVE RESERVATIONS</span>
                      <span>{formatTokens(budget.active_reserved_tokens)} · {formatUsd(budget.active_reserved_cost_usd)}</span>
                    </div>
                    <div class="mc-mono text-[10px] text-[var(--text-muted)]">
                      Warn {budget.warning_threshold_pct}% · Stop {budget.stop_threshold_pct}%
                    </div>
                  </div>
                </div>

                <!-- Inline Human Approval Card for Pending Extensions or Exhausted Budget -->
                {#if budget.pending_extensions.length > 0 || budget.exhausted}
                  <div class="rounded-lg border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] p-3 space-y-2">
                    <div class="flex items-center justify-between">
                      <strong class="text-[var(--accent-amber-badge)]">
                        {budget.pending_extensions.length > 0
                          ? `Budget extension approval required (${budget.pending_extensions.length})`
                          : 'Milestone budget exhausted — request extension'}
                      </strong>
                    </div>

                    {#each budget.pending_extensions as ext (ext.id)}
                      <div class="flex flex-wrap items-center justify-between gap-2 rounded border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-2">
                        <div class="mc-mono text-[11px]">
                          {#if ext.requested_add_tokens != null}<span>+{formatTokens(ext.requested_add_tokens)} tok </span>{/if}
                          {#if ext.requested_add_cost_usd != null}<span>+{formatUsd(ext.requested_add_cost_usd)} </span>{/if}
                          {#if ext.requested_add_elapsed_secs != null}<span>+{ext.requested_add_elapsed_secs}s </span>{/if}
                          {#if ext.reason}<span class="text-[var(--text-secondary)]">· {ext.reason}</span>{/if}
                        </div>
                        <div class="flex items-center gap-2">
                          <button
                            type="button"
                            onclick={() => void cockpit.decideBudgetExtension(budget.milestone_id, ext.id, true)}
                            class="rounded bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[11px] font-semibold text-[var(--btn-primary-text)]"
                          >
                            Approve extension
                          </button>
                          <button
                            type="button"
                            onclick={() => void cockpit.decideBudgetExtension(budget.milestone_id, ext.id, false)}
                            class="rounded border border-[var(--accent-red-border)] px-2.5 py-1 text-[11px] text-[var(--accent-red)]"
                          >
                            Deny
                          </button>
                        </div>
                      </div>
                    {/each}

                    <form onsubmit={submitExtensionRequest} class="grid grid-cols-2 gap-2 pt-1 sm:grid-cols-5">
                      <input type="number" min="1" placeholder="+Tokens" bind:value={extAddTokens} class="mc-mono rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px]" />
                      <input type="number" step="0.01" min="0" placeholder="+Cost ($)" bind:value={extAddCost} class="mc-mono rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px]" />
                      <input type="number" min="1" placeholder="+Secs" bind:value={extAddElapsed} class="mc-mono rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px]" />
                      <input type="text" placeholder="Reason" bind:value={extReason} class="rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px]" />
                      <button type="submit" class="rounded border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium hover:bg-[var(--bg-hover)]">
                        Request extension
                      </button>
                    </form>
                  </div>
                {/if}
              </div>
            {/if}

            <!-- Filter controls & Breakdown Table -->
            <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] overflow-hidden">
              <div class="flex flex-wrap items-center gap-2 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-4 py-2.5 text-xs">
                <input
                  type="text"
                  aria-label="Filter by provider"
                  placeholder="Provider"
                  bind:value={msProviderFilter}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono w-24 rounded border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px]"
                />
                <input
                  type="text"
                  aria-label="Filter by model"
                  placeholder="Model"
                  bind:value={msModelFilter}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono w-28 rounded border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px]"
                />
                <input
                  type="text"
                  aria-label="Filter by role"
                  placeholder="Role"
                  bind:value={msRoleFilter}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono w-24 rounded border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px]"
                />
                <input
                  type="text"
                  aria-label="Filter by stage"
                  placeholder="Stage"
                  bind:value={msStageFilter}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono w-24 rounded border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px]"
                />
                <select
                  aria-label="Filter by attempt status"
                  bind:value={msStatusFilter}
                  onchange={() => void reloadMilestone()}
                  class="mc-mono rounded border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px]"
                >
                  <option value="">All statuses</option>
                  <option value="completed">completed</option>
                  <option value="failed">failed</option>
                  <option value="cancelled">cancelled</option>
                  <option value="timed_out">timed_out</option>
                </select>
                <label class="inline-flex items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
                  <input type="checkbox" bind:checked={msIncludeRetries} onchange={() => void reloadMilestone()} />
                  <span>Include retries</span>
                </label>
                {#if report?.totals.missing_usage_calls}
                  <span class="mc-mono ml-auto rounded border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-0.5 text-[10px] text-[var(--accent-amber-badge)]">
                    MISSING TELEMETRY: {report.totals.missing_usage_calls} CALL(S)
                  </span>
                {/if}
              </div>

              {#if report}
                <div class="overflow-x-auto">
                  <table class="w-full border-collapse text-left text-xs">
                    <thead>
                      <tr class="border-b border-[var(--border-strong)] bg-[var(--bg-code-header)] text-[var(--text-muted)]">
                        <th class="mc-label px-4 py-2">ROLE</th>
                        <th class="mc-label px-3 py-2">MODEL</th>
                        <th class="mc-label px-3 py-2 text-right">CALLS</th>
                        <th class="mc-label px-3 py-2 text-right">INPUT</th>
                        <th class="mc-label px-3 py-2 text-right">OUTPUT</th>
                        <th class="mc-label px-3 py-2 text-right">COST</th>
                        <th class="mc-label px-3 py-2 text-right">DURATION</th>
                        <th class="mc-label px-4 py-2 text-right">RETRIES</th>
                      </tr>
                    </thead>
                    <tbody class="mc-mono divide-y divide-[var(--line-muted)]">
                      {#if report.by_role_model.length === 0}
                        <tr>
                          <td colspan="8" class="px-4 py-6 text-center font-sans text-[var(--text-muted)]">
                            No milestone usage entries match the current filters.
                          </td>
                        </tr>
                      {:else}
                        {#each report.by_role_model as row (`${row.role_name}-${row.provider_id}-${row.model_id}`)}
                          <tr class="hover:bg-[var(--bg-hover)]">
                            <td class="px-4 py-2 font-sans font-medium text-[var(--text-primary)]">{row.role_name}</td>
                            <td class="px-3 py-2">
                              <div>{shortModelLabel(row.model_id)}</div>
                              <div class="text-[10px] text-[var(--text-muted)]">{row.provider_id}</div>
                            </td>
                            <td class="px-3 py-2 text-right">{row.calls}</td>
                            <td class="px-3 py-2 text-right">{formatTokens(row.input_tokens)}</td>
                            <td class="px-3 py-2 text-right">{formatTokens(row.output_tokens)}</td>
                            <td class="px-3 py-2 text-right">
                              <div>{formatUsd(row.total_cost_usd)}</div>
                              <div class="flex flex-wrap justify-end gap-1 text-[9.5px] text-[var(--text-muted)]">
                                {#if row.measured_cost_usd > 0}
                                  <span class="text-[var(--accent-green)]">PAYG {formatUsd(row.measured_cost_usd)}</span>
                                {/if}
                                {#if row.estimated_cost_usd > 0}
                                  <span>~EST {formatUsd(row.estimated_cost_usd)}</span>
                                {/if}
                                {#if row.subscription_calls > 0}
                                  <span>SUB:{row.subscription_calls}</span>
                                {/if}
                                {#if row.missing_usage_calls > 0}
                                  <span class="text-[var(--accent-amber-badge)]">MISSING:{row.missing_usage_calls}</span>
                                {/if}
                              </div>
                            </td>
                            <td class="px-3 py-2 text-right">{formatDuration(row.duration_ms)}</td>
                            <td class="px-4 py-2 text-right">{row.retries}</td>
                          </tr>
                        {/each}
                      {/if}
                    </tbody>
                    <tfoot>
                      <tr class="mc-mono border-t-2 border-[var(--border-strong)] bg-[var(--bg-code-header)] font-semibold text-[var(--text-primary)]">
                        <td class="px-4 py-2 font-sans" colspan="2">Milestone Total</td>
                        <td class="px-3 py-2 text-right">{report.totals.calls}</td>
                        <td class="px-3 py-2 text-right">{formatTokens(report.totals.input_tokens)}</td>
                        <td class="px-3 py-2 text-right">{formatTokens(report.totals.output_tokens)}</td>
                        <td class="px-3 py-2 text-right">
                          <div>{formatUsd(report.totals.total_cost_usd)}</div>
                          <div class="text-[9.5px] font-normal text-[var(--text-muted)]">
                            {formatUsd(report.totals.measured_cost_usd)} measured · {formatUsd(report.totals.estimated_cost_usd)} est
                          </div>
                        </td>
                        <td class="px-3 py-2 text-right">{formatDuration(report.totals.duration_ms)}</td>
                        <td class="px-4 py-2 text-right">{report.totals.retries}</td>
                      </tr>
                    </tfoot>
                  </table>
                </div>
              {/if}
            </div>
          {/if}
        </section>

        <!-- Turn Telemetry -->
        <section class="col-span-12 space-y-4">
          <FigurePlate title="Turn telemetry" class="bg-[var(--bg-canvas)] px-2">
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

        <!-- Model Ledger -->
        <section class="col-span-12 space-y-3">
          <FigurePlate
            title="Model ledger"
            meta={`${groupedRows.length} ${groupedRows.length === 1 ? 'model' : 'models'}`}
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
                        class="px-4 py-8 text-center font-sans text-[12.5px] text-[var(--text-muted)]"
                      >
                        No telemetry recorded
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
</div>
