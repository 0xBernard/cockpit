<script lang="ts">
  import type { CodeIndexReport } from '$lib/types/cockpit';
  import { formatDuration, formatTokens } from '$lib/utils/format';

  let { report }: { report: CodeIndexReport } = $props();
  const labels: Record<string, string> = {
    selected: 'Context added',
    miss: 'No match',
    off: 'Auto context off',
    blocked: 'Read restricted',
    timeout: 'Selection timed out',
    unavailable: 'Index unavailable',
    disabled: 'Index off',
    tool_only: 'Tool only'
  };
  let stats = $derived(report.stats);
  function count(value: number, noun: string) {
    return `${value.toLocaleString()} ${noun}${value === 1 ? '' : 's'}`;
  }
</script>

<details class="mt-2 border-t border-[var(--line-muted)] pt-2 text-[11px] text-[var(--text-secondary)]">
  <summary class="cursor-pointer text-[var(--text-primary)]">
    <span class="font-semibold">Code index</span>
    <span class="mc-mono ml-1 text-[10px] text-[var(--text-muted)]">
      {#if !report.enabled}
        Off
      {:else if stats}
        {count(stats.files, 'file')} · {count(stats.definitions, 'symbol')}{stats.partial ? ' · partial' : ''}
      {:else}
        No current scan
      {/if}
    </span>
  </summary>
  <div class="mt-2 space-y-2 leading-relaxed">
    {#if report.enabled}
      <p>{report.persistent ? 'Local SQLite cache' : 'In memory'} · Auto context {report.auto_context ? 'on' : 'off'}</p>
      {#if stats}
        <p>
          Last scan took {formatDuration(stats.elapsed_ms)}. Reused {count(stats.reused, 'file')} and parsed {stats.parsed.toLocaleString()}.
          {#if stats.partial}Some files were skipped. Narrow the search to a folder for better coverage.{/if}
        </p>
      {/if}
    {/if}
    {#if report.usage.length}
      <p class="font-semibold text-[var(--text-primary)]">API and OAuth usage</p>
      {#each report.usage as row}
        <div class="border-t border-[var(--line-muted)] pt-1.5">
          <p class="break-all font-medium">{row.provider} · {row.model}</p>
          <p>{labels[row.status] ?? row.status} · {count(row.turns, 'turn')}</p>
          <p class="mc-mono text-[10px]">{count(row.index_calls, 'index call')} · {row.other_read_calls} {row.other_read_calls === 1 ? 'read or search' : 'reads or searches'}</p>
          {#if row.context_tokens_estimate > 0}
            <p>~{formatTokens(row.context_tokens_estimate)} tokens in hints, compared with ~{formatTokens(row.full_file_tokens_estimate)} for the full files.</p>
          {/if}
          {#if row.reported_input_tokens !== null && row.reported_turns > 0}
            <p>Mean input · {formatTokens(Math.round(row.reported_input_tokens / row.reported_turns))} tokens across {count(row.reported_turns, 'reported turn')}</p>
          {/if}
        </div>
      {/each}
      <p class="text-[10px] text-[var(--text-muted)]">Full-file estimates show text size. Actual savings depend on which files the model would read.</p>
    {:else if report.enabled}
      <p>Ask an API or OAuth model to trace a function in Work mode. Usage appears here after refresh.</p>
    {/if}
  </div>
</details>
