<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { formatDuration } from '$lib/utils/format';

  let { expanded = false }: { expanded?: boolean } = $props();
  type Assignment = { name: string; role: string; task: string; checks: string[] };
  const session = $derived(cockpit.activeSession);
  const message = $derived(session.messages.findLast(m => m.tool_invocations.some(t => t.tool_name === 'swarm_plan')));
  const plan = $derived(message?.tool_invocations.find(t => t.tool_name === 'swarm_plan'));
  const live = $derived(session.status === 'streaming' && message?.id === session.messages.at(-1)?.id);
  const jobs = $derived.by((): Assignment[] => {
    if (plan?.status !== 'ok' || !plan.result_text) return [];
    try { return JSON.parse(plan.result_text); } catch { return []; }
  });
  const calls = $derived(message?.tool_invocations.filter(t => t.tool_name.startsWith('swarm/@')) ?? []);
  const busy = $derived(calls.filter(t => t.status === 'running'));
  const errors = $derived(calls.filter(t => t.is_error));
  const status = $derived(!live ? message?.stop_reason === 'cancelled' ? 'Stopped' : plan?.is_error || message?.stop_reason === 'error' ? 'Interrupted' : 'Finished' :
    !jobs.length ? 'Planning' : calls.length > jobs.length ? 'Corrections' :
    calls.some(c => Array.isArray(c.args_json.checks) && c.args_json.checks.length) && busy.length ? 'Verification' :
    busy.length || calls.length < jobs.length ? 'Working' : 'Reporting');
</script>

{#if plan && (expanded || live)}
  <section class="mb-2 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3 text-xs">
    <div class="flex flex-wrap items-center gap-3">
      <strong class="text-[var(--accent-blue)]">Swarm · {status}</strong>
      {#if jobs.length}
        <span>{jobs.filter(j => !j.checks.length).length} workers · {jobs.filter(j => j.checks.length).length} verifiers</span>
        <span>{busy.length} active</span>
      {/if}
      {#if errors.length}<span class="text-[var(--accent-amber)]">{errors.length} failed</span>{/if}
      {#if !expanded}
        <button class="ml-auto text-[var(--accent-blue)]" onclick={() => cockpit.boardRequest = session.id}>Open board ↗</button>
      {:else if live}
        <button class="ml-auto text-[var(--accent-red)]" onclick={() => cockpit.cancelTurn()}>Stop swarm</button>
      {/if}
    </div>
    {#if expanded}
      <div class="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
        {#each jobs as job (job.name)}
          {@const turns = calls.filter(c => c.tool_name === 'swarm/@' + job.name)}
          {@const last = turns.at(-1)}
          <details class="min-w-0 rounded-lg border border-[var(--border-subtle)] p-2">
            <summary class="cursor-pointer">
              <strong>@{job.name}</strong> · {job.role}
              {#if typeof last?.args_json.model === 'string'}
                <span class="block break-all text-[var(--text-secondary)]">{last.args_json.provider} / {last.args_json.model}</span>
              {/if}
              <span class="float-right text-[var(--text-secondary)]">{last?.status ?? (live ? 'queued' : 'skipped')}</span>
              <div class="mt-1 text-[var(--text-muted)]">{job.checks.length ? 'Verifies ' + job.checks.map(n => '@' + n).join(', ') : turns.length > 1 ? 'Correction' : 'Worker'}</div>
            </summary>
            <p class="my-2 whitespace-pre-wrap break-words">{job.task}</p>
            {#if typeof last?.args_json.worktree === 'string'}
              <div class="my-2 space-y-1 break-all">
                <p class="font-semibold">Manual review required · no automatic merge</p>
                <code class="block select-text">{last.args_json.branch}</code>
                <code class="block select-text">{last.args_json.worktree}</code>
                <p>Base commit {String(last.args_json.base_commit).slice(0, 12)}</p>
              </div>
            {/if}
            {#each turns as t}
              <p class="mt-1 text-[var(--text-muted)]">{t.duration_ms != null ? formatDuration(t.duration_ms) : t.status}</p>
              <p class="max-h-52 overflow-auto whitespace-pre-wrap break-words">{t.result_text ?? ''}</p>
            {/each}
          </details>
        {/each}
      </div>
    {/if}
  </section>
{/if}
