import type {
  MessageUsage,
  MilestoneBillingMode,
  MilestoneUsageReport,
  UsageEvent
} from '$lib/types/cockpit';

export function formatTokens(n: number | null | undefined): string {
  if (n === null || n === undefined) return '—';
  if (n < 1000) return String(n);
  if (n < 10_000) return `${(n / 1000).toFixed(1)}k`;
  if (n < 1_000_000) return `${Math.round(n / 1000)}k`;
  return `${(n / 1_000_000).toFixed(2)}M`;
}

export function formatUsd(amount: number | null | undefined): string {
  if (amount === null || amount === undefined || !Number.isFinite(amount)) return '—';
  const abs = Math.abs(amount);
  const sign = amount < 0 ? '-' : '';
  if (abs === 0) return '$0.00';
  if (abs < 0.01) return `${sign}$${abs.toFixed(4)}`;
  if (abs < 100) return `${sign}$${abs.toFixed(2)}`;
  return `${sign}$${abs.toFixed(2)}`;
}

export function formatContextWindow(n: number | null | undefined): string {
  if (n === null || n === undefined) return '';
  if (n >= 1_000_000) return `${n / 1_000_000}M`;
  return `${Math.round(n / 1000)}k`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return '—';
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return `${mins}m ${secs}s`;
}

export function computeCacheHitRate(
  input: number | null | undefined,
  cacheRead: number | null | undefined
): number | null {
  if (input === null || input === undefined || cacheRead === null || cacheRead === undefined) {
    return null;
  }
  const denom = input + cacheRead;
  if (denom <= 0) return null;
  return Math.round((cacheRead / denom) * 100);
}

export function formatCacheRate(rate: number | null): string {
  return rate === null ? 'n/a' : `${rate}%`;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function formatRelativeTime(iso: string): string {
  const diffMs = Date.now() - new Date(iso).getTime();
  const mins = Math.floor(diffMs / 60_000);
  if (mins < 1) return 'just now';
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days === 1) return 'yesterday';
  if (days < 7) return `${days}d ago`;
  return new Date(iso).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}

export type RecencyGroup = 'Today' | 'Yesterday' | 'Last 7 Days' | 'Older';

export function getRecencyGroup(iso: string): RecencyGroup {
  const date = new Date(iso);
  const now = new Date();
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const ts = date.getTime();
  if (ts >= startOfToday) return 'Today';
  if (ts >= startOfToday - 86_400_000) return 'Yesterday';
  if (ts >= startOfToday - 7 * 86_400_000) return 'Last 7 Days';
  return 'Older';
}

export function shortModelLabel(modelId: string | null): string {
  if (!modelId) return 'Unknown';
  const last = modelId.split('/').pop() ?? modelId;
  return last;
}

export function quickHashHex(text: string): string {
  let h1 = 0xdeadbeef ^ text.length;
  let h2 = 0x41c6ce57 ^ text.length;
  for (let i = 0; i < text.length; i++) {
    const ch = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
  }
  const part1 = ((h1 >>> 0).toString(16)).padStart(8, '0');
  const part2 = ((h2 >>> 0).toString(16)).padStart(8, '0');
  return `${part1}${part2}${part1.slice(0, 4)}`;
}

export function summarizeUsageTooltip(usage: MessageUsage): string {
  const parts = [
    `Source: ${usage.usage_source}`,
    `Input: ${usage.input_tokens ?? 'n/a'}`,
    `Output: ${usage.output_tokens ?? 'n/a'}`,
    `Cache read: ${usage.cache_read_tokens ?? 'n/a'}`
  ];
  if (usage.cache_write_tokens !== null) parts.push(`Cache write: ${usage.cache_write_tokens}`);
  if (usage.reasoning_tokens !== null) parts.push(`Reasoning: ${usage.reasoning_tokens}`);
  if (usage.latency_ms !== null) parts.push(`Latency: ${formatDuration(usage.latency_ms)}`);
  return parts.join(' · ');
}

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0 ? Math.round((sorted[mid - 1] + sorted[mid]) / 2) : sorted[mid];
}

export function exportUsageCsv(events: UsageEvent[]): string {
  const headers = [
    'created_at',
    'provider_id',
    'model_id',
    'role_kind',
    'mode',
    'workspace_id',
    'input_tokens',
    'output_tokens',
    'cache_read_tokens',
    'cache_write_tokens',
    'reasoning_tokens',
    'latency_ms',
    'usage_source'
  ];
  const rows = events.map((e) =>
    [
      e.created_at,
      e.provider_id,
      e.model_id,
      e.role_kind,
      e.mode,
      e.workspace_id ?? '',
      e.input_tokens ?? '',
      e.output_tokens ?? '',
      e.cache_read_tokens ?? '',
      e.cache_write_tokens ?? '',
      e.reasoning_tokens ?? '',
      e.latency_ms ?? '',
      e.usage_source
    ]
      .map((cell) => `"${String(cell).replace(/"/g, '""')}"`)
      .join(',')
  );
  return [headers.join(','), ...rows].join('\n');
}

export function exportMilestoneUsageCsv(report: MilestoneUsageReport): string {
  const headers = [
    'milestone_id',
    'milestone_title',
    'created_at',
    'provider_id',
    'model_id',
    'role_name',
    'stage',
    'attempt_status',
    'is_retry',
    'billing_mode',
    'usage_available',
    'input_tokens',
    'output_tokens',
    'cache_read_tokens',
    'cache_write_tokens',
    'reasoning_tokens',
    'estimated_cost_usd',
    'duration_ms'
  ];
  const rows = report.entries.map((e) =>
    [
      e.milestone_id,
      report.milestone.title,
      e.created_at,
      e.provider_id,
      e.model_id,
      e.role_name,
      e.stage,
      e.attempt_status,
      e.is_retry,
      e.billing_mode,
      e.usage_available,
      e.input_tokens ?? '',
      e.output_tokens ?? '',
      e.cache_read_tokens ?? '',
      e.cache_write_tokens ?? '',
      e.reasoning_tokens ?? '',
      e.estimated_cost_usd ?? '',
      e.duration_ms
    ]
      .map((cell) => `"${String(cell).replace(/"/g, '""')}"`)
      .join(',')
  );
  return [headers.join(','), ...rows].join('\n');
}

export function formatBillingSourceLabel(
  billingMode: MilestoneBillingMode,
  usageAvailable: boolean
): { label: string; isMissing: boolean; isEstimated: boolean } {
  if (!usageAvailable || billingMode === 'unavailable') {
    return { label: 'MISSING TELEMETRY', isMissing: true, isEstimated: false };
  }
  switch (billingMode) {
    case 'measured_payg':
      return { label: 'MEASURED PAYG', isMissing: false, isEstimated: false };
    case 'subscription':
      return { label: 'SUBSCRIPTION (EST)', isMissing: false, isEstimated: true };
    case 'local':
      return { label: 'LOCAL', isMissing: false, isEstimated: false };
  }
}

export function triggerDownload(filename: string, content: string, mimeType: string): void {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
