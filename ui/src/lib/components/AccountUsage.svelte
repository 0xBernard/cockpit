<script lang="ts">
  import ChatGptUsage from './ChatGptUsage.svelte';
  import type { ProviderQuota, QuotaWindow } from '$lib/types/cockpit';
  import { formatUsd } from '$lib/utils/format';

  let { quota, showChatGptUsage = false }: { quota?: ProviderQuota; showChatGptUsage?: boolean } = $props();
  const rows = $derived(quota?.windows.filter(w => w.used_percent != null || w.used_label) ?? []);
  function reset(w: QuotaWindow) {
    if (!w.resets_at) return w.resets_in;
    const epoch = Number(w.resets_at);
    const date = Number.isFinite(epoch) ? new Date(epoch < 1e12 ? epoch * 1000 : epoch) : new Date(w.resets_at);
    if (!Number.isFinite(date.valueOf())) return w.resets_in;
    return date.toLocaleString(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
  }
</script>

<div class="space-y-2 text-[11px] text-[var(--text-secondary)]">
  {#if quota?.credits_remaining_usd != null || quota?.credit_units != null || quota?.usage_usd_24h != null}
    <div class="flex flex-wrap justify-between gap-x-2 gap-y-1">
      {#if quota?.credits_remaining_usd != null}
        <span>Prepaid balance <strong class="text-[var(--text-primary)]">{formatUsd(quota.credits_remaining_usd)}</strong></span>
      {/if}
      {#if quota?.credit_units != null}
        <span>Credits remaining <strong class="text-[var(--text-primary)]">{quota.credit_units}</strong></span>
      {/if}
      {#if quota?.usage_usd_24h != null}
        <span>24h usage <strong class="text-[var(--text-primary)]">{formatUsd(quota.usage_usd_24h)}</strong></span>
      {/if}
    </div>
  {/if}
  {#each rows as w}
    {@const pct = w.used_percent}
    {@const when = reset(w)}
    <div class="space-y-1">
      <div class="flex flex-wrap items-baseline justify-between gap-x-1">
        <span>{w.label}</span>
        <span class="mc-mono text-[var(--text-primary)]">
          {#if w.used_label}{w.used_label}{w.limit_label ? ' / ' + w.limit_label : ''}{/if}
          {#if pct != null}{Math.round(pct)}% used{/if}
        </span>
      </div>
      {#if pct != null}
        <div class="h-1 overflow-hidden rounded-full bg-[var(--track-bg)]">
          <div class="h-full" style:width={pct + '%'} style:background={pct >= 90 ? 'var(--accent-red)' : pct >= 75 ? 'var(--accent-amber)' : 'var(--accent-green)'}></div>
        </div>
      {/if}
      {#if when}<div class="text-[10px] text-[var(--text-muted)]">Resets {when}</div>{/if}
    </div>
  {/each}
  {#if showChatGptUsage}
    {#if quota?.provider_id === 'codex' && quota.note}<p>{quota.note}</p>{/if}
    <p>{#if quota?.provider_id === 'chatgpt'}View plan and app limits in ChatGPT settings. {/if}<ChatGptUsage /></p>
  {:else if quota?.note}<p>{quota.note}</p>
  {:else if !rows.length && quota?.credits_remaining_usd == null && quota?.credit_units == null && quota?.usage_usd_24h == null}
    <p>Account usage unavailable</p>
  {/if}
</div>
