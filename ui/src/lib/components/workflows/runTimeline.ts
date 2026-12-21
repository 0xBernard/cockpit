import type {
  Message, ProviderProfile, WorkflowRun, WorkflowRunStatus, WorkflowStepDef, WorkflowStepRun
} from '$lib/types/cockpit';

export const runLabels: Record<WorkflowRunStatus, string> = {
  running: 'Running',
  awaiting_decision: 'Needs review',
  interrupted: 'Interrupted',
  unknown: 'Check outcome',
  completed: 'Completed',
  aborted: 'Aborted'
};

export function needsAttention(status: WorkflowRunStatus) {
  return status === 'awaiting_decision' || status === 'interrupted' || status === 'unknown';
}

// Stack workflows must stay attached to the controller that owns their worktree.
export function canResumeRun(run: WorkflowRun) {
  return !run.summary_only && (run.status === 'interrupted' || run.status === 'unknown')
    && !run.idempotency_key?.startsWith('local-stack:');
}

export function activeGate(run: WorkflowRun) {
  if (run.status !== 'awaiting_decision') return null;
  return run.steps.findLast((s) => s.step_kind === 'gate' && s.status === 'awaiting_decision') ?? null;
}

export function runOrder(a: WorkflowRun, b: WorkflowRun) {
  const priority = (r: WorkflowRun) => needsAttention(r.status) ? 0 : r.status === 'running' ? 1 : 2;
  return priority(a) - priority(b) || b.updated_at.localeCompare(a.updated_at) || b.id.localeCompare(a.id);
}

export function elapsed(start: string, end: string | null, now: number) {
  const ms = (end ? Date.parse(end) : now) - Date.parse(start);
  if (!Number.isFinite(ms) || ms < 0) return '—';
  const seconds = Math.floor(ms / 1000);
  if (seconds < 1) return '<1s';
  if (seconds < 60) return seconds + 's';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return minutes + 'm ' + (seconds % 60) + 's';
  return Math.floor(minutes / 60) + 'h ' + (minutes % 60) + 'm';
}

export function runEnd(run: WorkflowRun) {
  return run.completed_at ?? (run.status === 'running' || run.status === 'awaiting_decision' ? null : run.updated_at);
}

export interface TimelineRow {
  index: number;
  title: string;
  kind: string;
  definition?: WorkflowStepDef;
  attempts: WorkflowStepRun[];
  latest?: WorkflowStepRun;
  state: string;
}

// Use the immutable, expanded plan attached to the run. An escalation is a decision
// about an existing step, and a retry is another attempt at the same position.
export function timeline(run: WorkflowRun): TimelineRow[] {
  const rows = new Map<number, TimelineRow>();
  try {
    const steps = JSON.parse(run.definition_json)?.steps;
    if (Array.isArray(steps)) {
      steps.forEach((def: WorkflowStepDef, index) => {
        if (!def?.id) return;
        rows.set(index, {
          index, title: def.title || def.id, kind: def.kind, definition: def,
          attempts: [], state: 'pending'
        });
      });
    }
  } catch {
    // Older records may only have the executed steps.
  }
  for (const step of run.steps) {
    const index = step.step_idx;
    let row = rows.get(index);
    if (!row) {
      row = { index, title: step.step_title, kind: step.step_kind, attempts: [], state: 'pending' };
      rows.set(index, row);
    }
    row.attempts.push(step);
    row.latest = step;
    row.state = step.is_escalation && step.decision === 'approved' ? 'overridden' : step.status;
  }
  for (const row of rows.values()) {
    if (run.status !== 'completed' && row.index > run.current_step_idx) {
      // After a revision the old outputs are still inspectable, but no longer count as done.
      row.state = 'pending';
    } else if (row.index === run.current_step_idx && run.status !== 'completed') {
      if (run.status === 'running') {
        if (!row.latest || row.latest.ended_at) row.state = 'running';
      } else if (run.status !== 'aborted' || !row.latest?.ended_at) {
        row.state = run.status;
      }
    }
  }
  return [...rows.values()].sort((a, b) => a.index - b.index);
}

export function stepUsage(step: WorkflowStepRun, message?: Message) {
  const usage = step.usage ?? message?.usage;
  return {
    provider: step.assistant_provider_id ?? message?.provider_id,
    model: step.assistant_model_id ?? message?.model_id,
    usage: usage && usage.usage_source !== 'unavailable' ? usage : null
  };
}

export function totals(
  steps: WorkflowStepRun[],
  messages: Map<string, Message>,
  providers: ProviderProfile[]
) {
  let input = 0, output = 0, cost = 0;
  let skills = 0, measured = 0, priced = 0;
  let estimated = false, partial = false;
  for (const step of steps) {
    if (step.step_kind !== 'skill') continue;
    skills += 1;
    const { usage, provider } = stepUsage(step, messages.get(step.assistant_message_id ?? ''));
    if (!usage || (usage.input_tokens == null && usage.output_tokens == null)) continue;
    partial ||= usage.input_tokens == null || usage.output_tokens == null;
    const inTokens = usage.input_tokens ?? 0;
    const outTokens = usage.output_tokens ?? 0;
    input += inTokens;
    output += outTokens;
    measured += 1;
    estimated ||= usage.usage_source === 'estimated';
    const profile = providers.find((p) => p.id === provider);
    const inRate = profile?.input_price_per_mtok;
    const outRate = profile?.output_price_per_mtok;
    if (usage.input_tokens == null || usage.output_tokens == null ||
        (inTokens > 0 && inRate == null) || (outTokens > 0 && outRate == null) ||
        (inRate == null && outRate == null)) continue;
    cost += (inTokens * (inRate ?? 0) + outTokens * (outRate ?? 0)) / 1_000_000;
    priced += 1;
  }
  return {
    input, output, tokens: measured ? input + output : null,
    estimated, partial: partial || measured < skills, skills,
    // A missing rate must never appear as a free call or a complete bill.
    cost: priced && priced === skills ? cost : null
  };
}
