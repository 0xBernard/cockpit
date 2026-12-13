import type { IconName } from '$lib/components/Icon.svelte';
import type {
  GateForm,
  OutputSchema,
  TriggerDef,
  WorkflowDefinition,
  WorkflowStepDef,
  WorkflowStepKind
} from '$lib/types/cockpit';

export interface StepKindMeta {
  kind: WorkflowStepKind;
  code: string;
  label: string;
  summary: string;
  icon: IconName;
  railClass: string;
  badgeClass: string;
}

export const STEP_KIND_META: Record<WorkflowStepKind, StepKindMeta> = {
  skill: {
    kind: 'skill',
    code: 'SKILL',
    label: 'AI Skill',
    summary: 'Agent turn with sandbox, prompt, skill, and typed outputs',
    icon: 'sparkles',
    railClass: 'border-l-[var(--accent-paper)]',
    badgeClass:
      'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
  },
  gate: {
    kind: 'gate',
    code: 'GATE',
    label: 'Human Gate',
    summary: 'Pause for approval, option pick, draft edits, or triage list',
    icon: 'shield',
    railClass: 'border-l-[var(--accent-amber)]',
    badgeClass:
      'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
  },
  check: {
    kind: 'check',
    code: 'CHECK',
    label: 'Verify Check',
    summary: 'Run deterministic check command and auto-fix on failure',
    icon: 'check',
    railClass: 'border-l-[var(--accent-green)]',
    badgeClass:
      'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
  },
  script: {
    kind: 'script',
    code: 'SCRIPT',
    label: 'Shell Script',
    summary: 'Run a CLI or shell command and capture artifacts',
    icon: 'terminal',
    railClass: 'border-l-[var(--text-secondary)]',
    badgeClass: 'border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)]'
  },
  count: {
    kind: 'count',
    code: 'COUNT',
    label: 'Count Guard',
    summary: 'Enforce threshold over JSON findings and loop to fix step',
    icon: 'bar-chart',
    railClass: 'border-l-[var(--accent-amber)]',
    badgeClass:
      'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
  }
};

export const STEP_KIND_ORDER: WorkflowStepKind[] = ['skill', 'gate', 'check', 'script', 'count'];

// Keep the editor default and the review template on the same findings vocabulary.
export const BLOCKING_SEVERITIES = ['CRITICAL', 'MAJOR'] as const;

export const OUTPUT_SCHEMAS: Array<{ value: OutputSchema; label: string; note: string }> = [
  { value: 'json_object', label: 'json_object', note: 'Arbitrary JSON object' },
  { value: 'triage_items', label: 'triage_items', note: 'Feeds triage_list gates' },
  { value: 'edit_drafts', label: 'edit_drafts', note: 'Feeds edit_text gates' },
  { value: 'pick_options', label: 'pick_options', note: 'Feeds pick_one gates' },
  { value: 'findings', label: 'findings', note: 'Structured findings for count guards' },
  { value: 'markdown', label: 'markdown', note: 'Plain Markdown artifact' }
];

export const GATE_FORMS: Array<{
  value: GateForm;
  label: string;
  expectedSchema: OutputSchema | null;
  note: string;
}> = [
  {
    value: 'approve',
    label: 'Approve / Revise',
    expectedSchema: null,
    note: 'Confirm, request revision with note, or abort'
  },
  {
    value: 'pick_one',
    label: 'Pick One',
    expectedSchema: 'pick_options',
    note: 'Select one option from pick_options JSON'
  },
  {
    value: 'edit_text',
    label: 'Edit Drafts',
    expectedSchema: 'edit_drafts',
    note: 'Review and edit text drafts from edit_drafts JSON'
  },
  {
    value: 'triage_list',
    label: 'Triage List',
    expectedSchema: 'triage_items',
    note: 'Assign a choice per item from triage_items JSON'
  }
];

export interface UpstreamArtifact {
  ref: string;
  sourceStepId: string | null;
  file: string;
  schema: OutputSchema | 'gate_decision' | 'runtime_meta' | 'artifact';
  label: string;
}

export function getUpstreamArtifacts(steps: WorkflowStepDef[], stepIdx: number): UpstreamArtifact[] {
  const artifacts: UpstreamArtifact[] = [
    {
      ref: 'run.json',
      sourceStepId: null,
      file: 'run.json',
      schema: 'runtime_meta',
      label: 'run.json · run metadata & goal'
    },
    {
      ref: 'trigger.json',
      sourceStepId: null,
      file: 'trigger.json',
      schema: 'runtime_meta',
      label: 'trigger.json · launch or trigger data'
    }
  ];

  const seen = new Set<string>(['run.json', 'trigger.json']);

  for (let i = 0; i < Math.min(stepIdx, steps.length); i++) {
    const s = steps[i];
    const sid = s.id.trim();
    if (!sid) continue;

    if (s.kind === 'skill' || s.kind === 'script') {
      if (s.output?.file?.trim()) {
        const f = s.output.file.trim().replace(/\\/g, '/');
        const ref = `${sid}/${f}`;
        if (!seen.has(ref)) {
          seen.add(ref);
          artifacts.push({
            ref,
            sourceStepId: sid,
            file: f,
            schema: s.output.schema,
            label: `${ref} (${s.output.schema})`
          });
        }
      }
      if (s.kind === 'script' && s.capture_stdout_as?.trim()) {
        const f = s.capture_stdout_as.trim().replace(/\\/g, '/');
        const ref = `${sid}/${f}`;
        if (!seen.has(ref)) {
          seen.add(ref);
          artifacts.push({
            ref,
            sourceStepId: sid,
            file: f,
            schema: 'artifact',
            label: `${ref} (stdout)`
          });
        }
      }
      for (const req of s.required_artifacts ?? []) {
        const f = req.trim().replace(/\\/g, '/');
        if (!f) continue;
        const ref = `${sid}/${f}`;
        if (!seen.has(ref)) {
          seen.add(ref);
          artifacts.push({
            ref,
            sourceStepId: sid,
            file: f,
            schema: 'artifact',
            label: `${ref} (required)`
          });
        }
      }
    } else if (s.kind === 'gate') {
      const ref = `${sid}/decision.json`;
      if (!seen.has(ref)) {
        seen.add(ref);
        artifacts.push({
          ref,
          sourceStepId: sid,
          file: 'decision.json',
          schema: 'gate_decision',
          label: `${ref} (gate decision)`
        });
      }
    }
  }

  return artifacts;
}

export interface BackwardLoop {
  id: string;
  fromIdx: number;
  toIdx: number;
  fromId: string;
  toId: string;
  kind: 'revise' | 'fix';
  label: string;
  lane: number;
}

export function getBackwardLoops(steps: WorkflowStepDef[]): BackwardLoop[] {
  const posById = new Map<string, number>();
  steps.forEach((s, idx) => {
    const id = s.id.trim();
    if (id) posById.set(id, idx);
  });

  const raw: Omit<BackwardLoop, 'lane'>[] = [];
  steps.forEach((step, fromIdx) => {
    if ((step.kind === 'gate' || step.kind === 'script') && step.revise_to?.trim()) {
      const target = step.revise_to.trim();
      const toIdx = posById.get(target);
      if (toIdx !== undefined && toIdx < fromIdx) {
        raw.push({
          id: `revise-${step.id}-${target}-${fromIdx}`,
          fromIdx,
          toIdx,
          fromId: step.id,
          toId: target,
          kind: 'revise',
          label: 'REVISE'
        });
      }
    } else if ((step.kind === 'check' || step.kind === 'count') && step.fix_step?.trim()) {
      const target = step.fix_step.trim();
      const toIdx = posById.get(target);
      if (toIdx !== undefined && toIdx < fromIdx) {
        raw.push({
          id: `fix-${step.id}-${target}-${fromIdx}`,
          fromIdx,
          toIdx,
          fromId: step.id,
          toId: target,
          kind: 'fix',
          label: step.max_auto_fix_attempts ? `FIX ×${step.max_auto_fix_attempts}` : 'MANUAL FIX'
        });
      }
    }
  });

  // Sort shorter spans first so inner arcs nest inside outer arcs cleanly.
  raw.sort((a, b) => a.fromIdx - a.toIdx - (b.fromIdx - b.toIdx) || a.toIdx - b.toIdx);

  const laneIntervals: Array<Array<[number, number]>> = [];
  return raw.map((loop) => {
    let assigned = 0;
    while (true) {
      const intervals = laneIntervals[assigned] ?? [];
      const overlaps = intervals.some(
        ([start, end]) => !(loop.fromIdx < start || loop.toIdx > end)
      );
      if (!overlaps) {
        if (!laneIntervals[assigned]) laneIntervals[assigned] = [];
        laneIntervals[assigned].push([loop.toIdx, loop.fromIdx]);
        break;
      }
      assigned += 1;
    }
    return { ...loop, lane: assigned };
  });
}

export function slugifyWorkflowId(raw: string): string {
  const slug = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^[^a-z0-9]+/, '')
    .replace(/-+$/g, '')
    .slice(0, 80);
  return slug;
}

export function nextStepId(steps: WorkflowStepDef[], kind: WorkflowStepKind): string {
  const existing = new Set(steps.map((s) => s.id.trim()));
  const base: Record<WorkflowStepKind, string> = {
    skill: 'step',
    gate: 'review',
    check: 'verify',
    script: 'script',
    count: 'guard'
  };
  const prefix = base[kind];
  if (!existing.has(prefix)) return prefix;
  let n = 2;
  while (existing.has(`${prefix}_${n}`)) n += 1;
  return `${prefix}_${n}`;
}

export function createDefaultStep(
  kind: WorkflowStepKind,
  existingSteps: WorkflowStepDef[],
  insertAtIdx: number
): WorkflowStepDef {
  const id = nextStepId(existingSteps, kind);
  const earlier = existingSteps.slice(0, insertAtIdx);
  const lastWritableSkill = [...earlier]
    .reverse()
    .find((s) => s.kind === 'skill' && s.sandbox === 'workspace_write');
  const lastRunnable = [...earlier]
    .reverse()
    .find((s) => s.kind === 'skill' || s.kind === 'script');
  const lastWithOutput = [...earlier]
    .reverse()
    .find((s) => (s.kind === 'skill' || s.kind === 'script') && Boolean(s.output?.file));

  switch (kind) {
    case 'skill':
      return {
        kind: 'skill',
        id,
        title: 'AI Step',
        skill: null,
        prompt: '',
        sandbox: 'read_only',
        fresh_context: false,
        captures_plan: false,
        include_diff: false,
        provider: null,
        model: null,
        verify: null,
        network: false,
        inputs: [],
        output: null,
        required_artifacts: [],
        timeout_secs: 600,
        side_effecting: false
      };
    case 'gate':
      return {
        kind: 'gate',
        id,
        title: 'Human Review',
        description: null,
        form: 'approve',
        items_from: null,
        choices: [],
        revise_to: lastRunnable?.id ?? null,
        skip_when: null
      };
    case 'check':
      return {
        kind: 'check',
        id,
        title: 'Verify Workspace',
        command: 'auto',
        timeout_secs: 300,
        max_auto_fix_attempts: lastWritableSkill ? 1 : 0,
        fix_step: lastWritableSkill?.id ?? '',
        skipped: false
      };
    case 'script':
      return {
        kind: 'script',
        id,
        title: 'Run Script',
        command: 'echo "{}"',
        timeout_secs: 120,
        side_effecting: false,
        capture_stdout_as: null,
        output: null,
        required_artifacts: [],
        revise_to: null
      };
    case 'count':
      return {
        kind: 'count',
        id,
        title: 'Findings Threshold',
        source_step: lastWithOutput?.id ?? lastRunnable?.id ?? '',
        file:
          lastWithOutput && (lastWithOutput.kind === 'skill' || lastWithOutput.kind === 'script')
            ? (lastWithOutput.output?.file ?? 'findings.json')
            : 'findings.json',
        items_field: 'items',
        filter: null,
        max_count: 0,
        max_auto_fix_attempts: lastWritableSkill ? 1 : 0,
        fix_step: lastWritableSkill?.id ?? ''
      };
  }
}

// These literal sample commands run under cmd.exe on Windows and sh elsewhere.
// Only use the fixed JSON strings below, never interpolate workflow inputs here.
function sampleCommand(data: 'items' | 'result' | 'trigger') {
  const sample = {
    items: '{"items":[{"id":"sample","title":"Check the README for test instructions"}]}',
    result: '{"ok":true}',
    trigger: '{"fire":false}'
  }[data];
  return typeof navigator !== 'undefined' && /Windows/i.test(navigator.userAgent)
    ? `echo ${sample}`
    : `echo '${sample}'`;
}

export interface WorkflowTemplate {
  key: string;
  label: string;
  tagline: string;
  build: (id: string) => WorkflowDefinition;
}

export const WORKFLOW_TEMPLATES: WorkflowTemplate[] = [
  {
    key: 'plan-build-verify',
    label: 'Plan · Gate · Build · Verify',
    tagline: 'Draft a plan in read-only mode, approve it, implement, and auto-verify',
    build: (id) => ({
      id,
      title: 'Plan & Deliver',
      description:
        'Analyze the codebase in read-only mode, pause for human plan approval, implement changes, and run verification.',
      trigger: null,
      worktree: null,
      on_failure: null,
      steps: [
        {
          kind: 'skill',
          id: 'plan',
          title: 'Draft Implementation Plan',
          skill: null,
          prompt:
            'Inspect the workspace and produce a concise, concrete implementation plan covering exact files, edge cases, and verification.',
          sandbox: 'read_only',
          fresh_context: false,
          captures_plan: true,
          include_diff: false,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: ['run.json'],
          output: null,
          required_artifacts: [],
          timeout_secs: 600,
          side_effecting: false
        },
        {
          kind: 'gate',
          id: 'approve_plan',
          title: 'Approve Plan',
          description: 'Review the proposed plan before modifying workspace files.',
          form: 'approve',
          items_from: null,
          choices: [],
          revise_to: 'plan',
          skip_when: null
        },
        {
          kind: 'skill',
          id: 'implement',
          title: 'Implement Approved Plan',
          skill: null,
          prompt:
            'Execute the approved plan cleanly. Keep edits focused and avoid unrelated refactors.',
          sandbox: 'workspace_write',
          fresh_context: false,
          captures_plan: false,
          include_diff: false,
          provider: null,
          model: null,
          verify: 'auto',
          network: false,
          inputs: [],
          output: null,
          required_artifacts: [],
          timeout_secs: 900,
          side_effecting: false
        }
      ]
    })
  },
  {
    key: 'triage-fix-ship',
    label: 'Fetch · Triage · Fix · Draft · Push',
    tagline: 'Example only. Replace the Fetch and Publish commands before use.',
    build: (id) => ({
      id,
      title: 'Triage & Ship Pipeline',
      description:
        'Try triage, fixes and reply review. Replace the sample fetch and publish commands to connect a real service.',
      trigger: null,
      worktree: null,
      on_failure: null,
      steps: [
        {
          kind: 'script',
          id: 'fetch',
          title: 'Fetch Sample Items',
          command: sampleCommand('items'),
          timeout_secs: 60,
          side_effecting: false,
          capture_stdout_as: 'items.json',
          output: { file: 'items.json', schema: 'json_object' },
          required_artifacts: [],
          revise_to: null
        },
        {
          kind: 'skill',
          id: 'validate',
          title: 'Validate Items',
          skill: null,
          prompt:
            'Inspect every item in fetch/items.json against the repository and return structured triage_items JSON.',
          sandbox: 'read_only',
          fresh_context: false,
          captures_plan: false,
          include_diff: false,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: ['fetch/items.json'],
          output: { file: 'verdicts.json', schema: 'triage_items' },
          required_artifacts: [],
          timeout_secs: 600,
          side_effecting: false
        },
        {
          kind: 'gate',
          id: 'triage',
          title: 'Triage Findings',
          description: null,
          form: 'triage_list',
          items_from: 'validate/verdicts.json',
          choices: ['fix', 'push_back', 'ignore'],
          revise_to: 'validate',
          skip_when: null
        },
        {
          kind: 'skill',
          id: 'fix',
          title: 'Apply Approved Fixes',
          skill: null,
          prompt: 'Apply only the items marked fix in triage/decision.json.',
          sandbox: 'workspace_write',
          fresh_context: false,
          captures_plan: false,
          include_diff: false,
          provider: null,
          model: null,
          verify: 'auto',
          network: false,
          inputs: ['fetch/items.json', 'validate/verdicts.json', 'triage/decision.json'],
          output: null,
          required_artifacts: [],
          timeout_secs: 1200,
          side_effecting: false
        },
        {
          kind: 'skill',
          id: 'draft_notes',
          title: 'Draft Summary Replies',
          skill: null,
          prompt: 'Draft concise reply text matching the git diff for each triaged item.',
          sandbox: 'read_only',
          fresh_context: true,
          captures_plan: false,
          include_diff: true,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: ['triage/decision.json'],
          output: { file: 'replies.json', schema: 'edit_drafts' },
          required_artifacts: [],
          timeout_secs: 300,
          side_effecting: false
        },
        {
          kind: 'gate',
          id: 'approve_replies',
          title: 'Review & Edit Drafts',
          description: null,
          form: 'edit_text',
          items_from: 'draft_notes/replies.json',
          choices: [],
          revise_to: 'draft_notes',
          skip_when: null
        },
        {
          kind: 'script',
          id: 'publish',
          title: 'Simulate Publishing',
          command: sampleCommand('result'),
          timeout_secs: 120,
          side_effecting: true,
          capture_stdout_as: 'result.json',
          output: { file: 'result.json', schema: 'json_object' },
          required_artifacts: [],
          revise_to: null
        }
      ]
    })
  },
  {
    key: 'review-count-loop',
    label: 'Build · Review · Count Loop',
    tagline: 'Implement, review, and retry until critical and major findings are resolved',
    build: (id) => ({
      id,
      title: 'Build & Review Loop',
      description:
        'Implement changes, run an isolated review pass emitting findings JSON, and loop until critical and major findings reach zero.',
      trigger: null,
      worktree: null,
      on_failure: null,
      steps: [
        {
          kind: 'skill',
          id: 'implement',
          title: 'Implement Changes',
          skill: null,
          prompt: 'Implement the requested change cleanly and thoroughly.',
          sandbox: 'workspace_write',
          fresh_context: false,
          captures_plan: false,
          include_diff: false,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: ['run.json'],
          output: null,
          required_artifacts: [],
          timeout_secs: 900,
          side_effecting: false
        },
        {
          kind: 'check',
          id: 'verify',
          title: 'Run Workspace Checks',
          command: 'auto',
          timeout_secs: 300,
          max_auto_fix_attempts: 2,
          fix_step: 'implement',
          skipped: false
        },
        {
          kind: 'skill',
          id: 'audit',
          title: 'Code Review Audit',
          skill: null,
          prompt:
            'Review the workspace git diff and emit structured findings JSON with severity (CRITICAL, MAJOR, MINOR or NIT).',
          sandbox: 'read_only',
          fresh_context: true,
          captures_plan: false,
          include_diff: true,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: [],
          output: { file: 'findings.json', schema: 'findings' },
          required_artifacts: [],
          timeout_secs: 600,
          side_effecting: false
        },
        {
          kind: 'count',
          id: 'critical_gate',
          title: 'Zero Critical or Major Findings',
          source_step: 'audit',
          file: 'findings.json',
          items_field: 'items',
          filter: { field: 'severity', in: [...BLOCKING_SEVERITIES] },
          max_count: 0,
          max_auto_fix_attempts: 2,
          fix_step: 'implement'
        }
      ]
    })
  },
  {
    key: 'blank',
    label: 'Blank Pipeline',
    tagline: 'Minimal single-step workflow ready to customize from scratch',
    build: (id) => ({
      id,
      title: 'New Workflow',
      description: '',
      trigger: null,
      worktree: null,
      on_failure: null,
      steps: [
        {
          kind: 'skill',
          id: 'step_1',
          title: 'Initial Step',
          skill: null,
          prompt: 'Describe what this step should accomplish.',
          sandbox: 'read_only',
          fresh_context: false,
          captures_plan: false,
          include_diff: false,
          provider: null,
          model: null,
          verify: null,
          network: false,
          inputs: [],
          output: null,
          required_artifacts: [],
          timeout_secs: 600,
          side_effecting: false
        }
      ]
    })
  }
];

export function createDefaultTriggerDef(opts: {
  workspacePath?: string | null;
  provider?: string;
  model?: string;
  allowedWorkflows?: string[];
}): TriggerDef {
  return {
    kind: 'script',
    command: sampleCommand('trigger'),
    every_minutes: 5,
    timeout_secs: 30,
    workspace_id: null,
    workspace_path: opts.workspacePath ?? '',
    provider: opts.provider || 'claude',
    model: opts.model || '',
    reasoning_effort: null,
    allowed_workflows: opts.allowedWorkflows ?? [],
    max_concurrent_runs: 1,
    lock_provider: false,
    on_start_failure: null,
    max_runs_per_window: 6,
    window_hours: 24,
    enabled: false
  };
}
