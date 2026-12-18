<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { Board, BoardWorkerStatus } from '$lib/transport/client';
  import type { DelegationNode, WorkerStatus } from '$lib/types/cockpit';
  import { formatDuration } from '$lib/utils/format';

  let { expanded = false, board = undefined }: { expanded?: boolean; board?: Board } = $props();
  type Assignment = {
    name: string;
    role: string;
    task: string;
    checks: string[];
    depends_on?: string[];
    missing_prerequisites?: string[];
  };
  const WORKER_TERMINAL_STATUSES = new Set<string>([
    'completed',
    'incomplete',
    'blocked',
    'tool_limit_reached',
    'unreported',
    'skipped_missing_prereqs',
    'failed'
  ]);
  const WORKER_ISSUE_STATUSES = new Set<string>([
    'incomplete',
    'blocked',
    'tool_limit_reached',
    'unreported',
    'skipped_missing_prereqs',
    'failed'
  ]);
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
  const boardWorkerStatuses = $derived(board?.worker_statuses ?? []);

  function parseJsonObject(raw: string | null | undefined): Record<string, unknown> | null {
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)
        : null;
    } catch {
      return null;
    }
  }

  function validWorkerStatus(raw: unknown): WorkerStatus | 'running' | null {
    if (typeof raw !== 'string') return null;
    if (raw === 'running' || WORKER_TERMINAL_STATUSES.has(raw)) {
      return raw as WorkerStatus | 'running';
    }
    return null;
  }

  function stringArray(raw: unknown): string[] {
    if (!Array.isArray(raw)) return [];
    return raw.filter((x): x is string => typeof x === 'string' && x.trim().length > 0);
  }

  function resolveJobInfo(job: Assignment): {
    status: string;
    missingPrereqs: string[];
    dependsOn: string[];
  } {
    const turns = calls.filter((c) => c.tool_name === 'swarm/@' + job.name);
    const last = turns.at(-1);
    const boardEntry = boardWorkerStatuses.find((w) => w.name === job.name);
    const delEntry = delegations.find(
      (d) => d.role_name === job.name || d.role_name === '@' + job.name
    );
    const parsedResult = parseJsonObject(last?.result_text);

    const status =
      boardEntry?.status ??
      validWorkerStatus(last?.worker_status) ??
      validWorkerStatus(last?.args_json?.status) ??
      validWorkerStatus(last?.args_json?.worker_status) ??
      validWorkerStatus(parsedResult?.worker_status) ??
      validWorkerStatus(parsedResult?.status) ??
      validWorkerStatus(delEntry?.worker_status) ??
      (last?.status === 'ok'
        ? 'completed'
        : last?.status === 'error' || last?.status === 'timeout'
          ? 'failed'
          : last?.status ?? (live ? 'queued' : 'skipped'));

    const missingPrereqs = [
      ...new Set([
        ...stringArray(boardEntry?.missing_prerequisites),
        ...stringArray(last?.missing_prerequisites),
        ...stringArray(last?.args_json?.missing_prerequisites),
        ...stringArray(parsedResult?.missing_prerequisites),
        ...stringArray(delEntry?.missing_prerequisites),
        ...stringArray(job.missing_prerequisites)
      ])
    ];
    const dependsOn = [
      ...new Set([...stringArray(boardEntry?.depends_on), ...stringArray(job.depends_on)])
    ];

    return { status, missingPrereqs, dependsOn };
  }

  function workerBadgeClass(status: string): string {
    if (status === 'completed' || status === 'ok') {
      return 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]';
    }
    if (status === 'failed' || status === 'error' || status === 'timed_out') {
      return 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]';
    }
    if (WORKER_ISSUE_STATUSES.has(status)) {
      return 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]';
    }
    if (status === 'running' || status === 'queued') {
      return 'border-[var(--accent-blue)]/40 bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]';
    }
    return 'border-[var(--line)] bg-[var(--bg-input)] text-[var(--text-secondary)]';
  }

  const issueCount = $derived.by(() => {
    if (jobs.length > 0) {
      return jobs.filter((job) => WORKER_ISSUE_STATUSES.has(resolveJobInfo(job).status)).length;
    }
    if (boardWorkerStatuses.length > 0) {
      return boardWorkerStatuses.filter((w) => w.failed || WORKER_ISSUE_STATUSES.has(w.status)).length;
    }
    return errors.length;
  });

  const status = $derived(
    !live
      ? message?.stop_reason === 'cancelled'
        ? 'Stopped'
        : plan?.is_error || message?.stop_reason === 'error'
          ? 'Interrupted'
          : issueCount > 0
            ? 'Finished with issues'
            : 'Finished'
      : !jobs.length
        ? 'Planning'
        : calls.length > jobs.length
          ? 'Corrections'
          : calls.some((c) => Array.isArray(c.args_json.checks) && c.args_json.checks.length) &&
              busy.length
            ? 'Verification'
            : busy.length || calls.length < jobs.length
              ? 'Working'
              : 'Reporting'
  );

  const delegations = $derived.by((): DelegationNode[] => {
    const list = board?.delegations ?? cockpit.delegations.filter(
      (d) => d.parent_session_id === session.id || d.child_session_id === session.id
    );
    return [...list].sort((a, b) => a.depth - b.depth || a.created_at.localeCompare(b.created_at));
  });

  const orderedDelegations = $derived.by((): Array<{ node: DelegationNode; indent: number }> => {
    const byParent = new Map<string | null, DelegationNode[]>();
    const ids = new Set(delegations.map((d) => d.id));
    for (const d of delegations) {
      const parent = d.parent_delegation_id && ids.has(d.parent_delegation_id) ? d.parent_delegation_id : null;
      const group = byParent.get(parent) ?? [];
      group.push(d);
      byParent.set(parent, group);
    }
    const out: Array<{ node: DelegationNode; indent: number }> = [];
    const visit = (parentId: string | null, indent: number) => {
      for (const node of byParent.get(parentId) ?? []) {
        out.push({ node, indent });
        visit(node.id, indent + 1);
      }
    };
    visit(null, 0);
    return out;
  });

  const continuation = $derived(board?.continuation ?? cockpit.sessionContinuations[session.id] ?? null);
  const coverage = $derived(board?.verifier_coverage ?? null);
  const hasActiveDelegation = $derived(
    delegations.some((d) => d.status === 'queued' || d.status === 'running' || d.status === 'paused')
  );

  function isDelegationActive(d: DelegationNode): boolean {
    return d.status === 'queued' || d.status === 'running' || d.status === 'paused';
  }
</script>

{#if (plan && (expanded || live)) || (expanded && (delegations.length > 0 || coverage || continuation?.enabled || boardWorkerStatuses.length > 0))}
  <section class="mb-2 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3 text-xs">
    <div class="flex flex-wrap items-center gap-3">
      <strong class="text-[var(--accent-blue)]">Swarm · {plan ? status : hasActiveDelegation ? 'Delegated' : 'History'}</strong>
      {#if board?.coordinator}
        <span class="mc-mono rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px]">
          Coordinator: @{board.coordinator}
        </span>
      {/if}
      {#if jobs.length}
        <span>{jobs.filter(j => !j.checks.length).length} workers · {jobs.filter(j => j.checks.length).length} verifiers</span>
        <span>{busy.length} active</span>
      {/if}
      {#if issueCount > 0}
        <span class="text-[var(--accent-amber)]">{issueCount} failed / incomplete</span>
      {/if}
      {#if continuation?.enabled}
        <span class="mc-mono rounded border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px]">
          Auto-continue {continuation.iterations_used}/{continuation.max_iterations}
          {continuation.consecutive_failures > 0 ? ` (${continuation.consecutive_failures} err)` : ''}
        </span>
      {/if}
      {#if !expanded}
        <button class="ml-auto text-[var(--accent-blue)]" onclick={() => cockpit.boardRequest = session.id}>Open board ↗</button>
      {:else if live}
        <button class="ml-auto text-[var(--accent-red)]" onclick={() => cockpit.cancelTurn()}>Stop swarm</button>
      {/if}
    </div>

    {#if coverage}
      <div class="mt-2 rounded-lg border px-2.5 py-1.5 {coverage.complete && !coverage.omitted_files.length
        ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
        : 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'}">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <strong>Verifier coverage: {coverage.complete ? 'Complete' : 'Incomplete'}</strong>
          <span class="mc-mono text-[10.5px]">
            {coverage.inspected_files.length} inspected · {coverage.omitted_files.length} omitted
          </span>
        </div>
        {#if coverage.omitted_files.length > 0}
          <p class="mt-1 text-[11px]">
            Omitted files: <span class="mc-mono">{coverage.omitted_files.slice(0, 8).join(', ')}{coverage.omitted_files.length > 8 ? ` (+${coverage.omitted_files.length - 8} more)` : ''}</span>
          </p>
        {/if}
        {#if coverage.reason}
          <p class="mt-0.5 text-[11px]">{coverage.reason}</p>
        {/if}
        {#if coverage.warnings?.length}
          <ul class="mt-1 list-disc pl-4 text-[11px]">
            {#each coverage.warnings as w}
              <li>{w}</li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}

    {#if expanded && orderedDelegations.length > 0}
      <div class="mt-3 space-y-1.5 border-t border-[var(--line)] pt-2">
        <div class="mc-label text-[10px] text-[var(--text-muted)]">DELEGATION TREE ({orderedDelegations.length})</div>
        {#each orderedDelegations as { node, indent } (node.id)}
          <div
            class="flex flex-wrap items-center justify-between gap-2 rounded border border-[var(--line)] bg-[var(--bg-canvas)] px-2.5 py-1.5"
            style="margin-left: {Math.min(indent, 4) * 14}px;"
          >
            <div class="min-w-0 flex-1 space-y-0.5">
              <div class="flex flex-wrap items-center gap-2">
                <span class="mc-mono font-semibold">{node.role_name || node.kind}</span>
                {#if node.stage}
                  <span class="mc-mono rounded border border-[var(--line)] px-1 text-[10px] text-[var(--text-muted)]">{node.stage}</span>
                {/if}
                <span class="mc-mono text-[10px] uppercase {node.status === 'completed'
                  ? 'text-[var(--accent-green)]'
                  : node.status === 'failed' || node.status === 'timed_out'
                    ? 'text-[var(--accent-red)]'
                    : 'text-[var(--accent-blue)]'}">
                  {node.status}
                </span>
                {#if node.worker_status && node.worker_status !== node.status}
                  <span class="mc-mono rounded border px-1.5 py-0 text-[10px] {workerBadgeClass(node.worker_status)}">
                    {node.worker_status}
                  </span>
                {/if}
                {#if node.timeout_kind}
                  <span class="mc-mono text-[10px] text-[var(--accent-red)]">
                    [{node.timeout_kind}{node.timeout_source ? `: ${node.timeout_source}` : ''}]
                  </span>
                {/if}
              </div>
              {#if node.missing_prerequisites?.length}
                <p class="mc-mono text-[10.5px] text-[var(--accent-amber-badge)]">
                  Missing prerequisites: {node.missing_prerequisites.join(', ')}
                </p>
              {/if}
              {#if node.error_message || node.result_summary || node.partial_output}
                <p class="truncate text-[11px] text-[var(--text-secondary)]">
                  {node.error_message || node.result_summary || node.partial_output}
                </p>
              {/if}
            </div>
            {#if isDelegationActive(node)}
              <button
                type="button"
                onclick={() => void cockpit.cancelDelegation(node.id)}
                class="rounded border border-[var(--accent-red-border)] px-2 py-0.5 text-[11px] text-[var(--accent-red)] hover:bg-[var(--accent-red-soft)]"
              >
                Cancel
              </button>
            {/if}
          </div>
        {/each}
      </div>
    {/if}

    {#if expanded && jobs.length > 0}
      <div class="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
        {#each jobs as job (job.name)}
          {@const turns = calls.filter(c => c.tool_name === 'swarm/@' + job.name)}
          {@const last = turns.at(-1)}
          {@const info = resolveJobInfo(job)}
          <details class="min-w-0 rounded-lg border border-[var(--border-subtle)] p-2">
            <summary class="cursor-pointer">
              <strong>@{job.name}</strong> · {job.role}
              <span class="mc-mono float-right rounded border px-1.5 py-0 text-[10px] {workerBadgeClass(info.status)}">{info.status}</span>
              {#if typeof last?.args_json.model === 'string'}
                <span class="block break-all text-[var(--text-secondary)]">{last.args_json.provider} / {last.args_json.model}</span>
              {/if}
              <div class="mt-1 text-[var(--text-muted)]">{job.checks.length ? 'Verifies ' + job.checks.map(n => '@' + n).join(', ') : turns.length > 1 ? 'Correction' : 'Worker'}</div>
              {#if info.dependsOn.length > 0}
                <div class="mc-mono mt-0.5 text-[10.5px] text-[var(--text-muted)]">Depends on: {info.dependsOn.join(', ')}</div>
              {/if}
            </summary>
            {#if info.missingPrereqs.length > 0}
              <div class="my-1.5 rounded border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-1 text-[11px] text-[var(--accent-amber-badge)]">
                <strong>Missing prerequisites:</strong>
                <span class="mc-mono">{info.missingPrereqs.join(', ')}</span>
              </div>
            {/if}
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
    {:else if expanded && boardWorkerStatuses.length > 0}
      <div class="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
        {#each boardWorkerStatuses as w (w.name)}
          <div class="min-w-0 rounded-lg border border-[var(--border-subtle)] p-2">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <span class="font-semibold">@{w.name}{w.role ? ` · ${w.role}` : ''}</span>
              <span class="mc-mono rounded border px-1.5 py-0 text-[10px] {workerBadgeClass(w.status)}">{w.status}</span>
            </div>
            <div class="mt-1 text-[var(--text-muted)]">{w.is_verifier ? 'Verifier' : 'Worker'}</div>
            {#if w.depends_on?.length}
              <div class="mc-mono mt-0.5 text-[10.5px] text-[var(--text-muted)]">Depends on: {w.depends_on.join(', ')}</div>
            {/if}
            {#if w.missing_prerequisites?.length}
              <div class="mt-1.5 rounded border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-1 text-[11px] text-[var(--accent-amber-badge)]">
                <strong>Missing prerequisites:</strong>
                <span class="mc-mono">{w.missing_prerequisites.join(', ')}</span>
              </div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}
