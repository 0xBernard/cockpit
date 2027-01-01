<script lang="ts">
  import { retiredId, selectionError } from '$lib/modelPolicy';
  import { triggerInterval } from '$lib/utils/workflows';
  import { untrack } from 'svelte';
  import TriggerRunSettings from './TriggerRunSettings.svelte';
  import FigurePlate from '$lib/components/FigurePlate.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type {
    GateForm,
    OutputSchema,
    SandboxPolicy,
    TriggerDef,
    WorkflowDefinition,
    WorkflowStepDef,
    WorkflowValidationIssue,
    WorktreeCleanupPolicy
  } from '$lib/types/cockpit';
  import {
    BLOCKING_SEVERITIES,
    createDefaultTriggerDef,
    GATE_FORMS,
    getUpstreamArtifacts,
    OUTPUT_SCHEMAS,
    STEP_KIND_META
  } from './workflowTemplates';

  let {
    definition,
    scope,
    workspaceId,
    projectId,
    isNew = false,
    sourcePath = null,
    selectedStepIdx,
    issues = [],
    onMutateDefinition,
    onChangeScope,
    onRenameStepId
  }: {
    definition: WorkflowDefinition;
    scope: 'global' | 'workspace';
    workspaceId: string | null;
    projectId: string;
    isNew?: boolean;
    sourcePath?: string | null;
    selectedStepIdx: number | null;
    issues: WorkflowValidationIssue[];
    onMutateDefinition: (mutator: (def: WorkflowDefinition) => void) => void;
    onChangeScope: (nextScope: 'global' | 'workspace', nextWorkspaceId: string | null) => void;
    onRenameStepId: (idx: number, nextId: string) => void;
  } = $props();

  let showAdvanced = $state(false);
  let customInputText = $state('');
  let customArtifactText = $state('');
  let choiceInputText = $state('');
  let filterInText = $state('');
  let skipEqualsText = $state('');

  let selectedStep = $derived<WorkflowStepDef | null>(
    selectedStepIdx !== null ? (definition.steps[selectedStepIdx] ?? null) : null
  );

  let upstreamArtifacts = $derived(
    selectedStepIdx !== null ? getUpstreamArtifacts(definition.steps, selectedStepIdx) : []
  );

  let earlierSteps = $derived(
    selectedStepIdx !== null ? definition.steps.slice(0, selectedStepIdx) : []
  );

  let earlierRunnableSteps = $derived(
    earlierSteps.filter((s) => s.kind === 'skill' || s.kind === 'script')
  );

  let earlierWritableSkills = $derived(
    earlierSteps.filter((s) => s.kind === 'skill' && s.sandbox === 'workspace_write')
  );

  let activeIssues = $derived.by(() => {
    if (selectedStepIdx === null) {
      return issues.filter((i) => !i.step_id);
    }
    const sid = selectedStep?.id;
    if (!sid) return [];
    return issues.filter((i) => i.step_id === sid);
  });

  let lastSelectionKey = '';

  // Sync helper text fields only when switching workflow or selected step index.
  $effect(() => {
    const key = `${definition.id}:${selectedStepIdx ?? 'wf'}`;
    if (key === lastSelectionKey) return;
    lastSelectionKey = key;

    const s = untrack(() => selectedStep);
    showAdvanced = false;
    customInputText = '';
    customArtifactText = '';
    choiceInputText = '';
    if (s?.kind === 'count' && s.filter?.in) {
      filterInText = s.filter.in.join(', ');
    } else {
      filterInText = '';
    }
    if (s?.kind === 'gate' && s.skip_when) {
      skipEqualsText = JSON.stringify(s.skip_when.equals);
    } else {
      skipEqualsText = 'true';
    }
  });

  function updateStep(fn: (step: WorkflowStepDef) => void) {
    if (selectedStepIdx === null) return;
    const idx = selectedStepIdx;
    onMutateDefinition((def) => {
      const target = def.steps[idx];
      if (target) fn(target);
    });
  }

  function applyFixHint(issue: WorkflowValidationIssue) {
    if (issue.fix_hint === 'enable_fresh_context' && issue.step_id) {
      onMutateDefinition((def) => {
        const s = def.steps.find((st) => st.id === issue.step_id);
        if (s && s.kind === 'skill') s.fresh_context = true;
      });
    }
  }

  function toggleInputRef(ref: string) {
    updateStep((s) => {
      if (s.kind !== 'skill') return;
      if (s.inputs.includes(ref)) {
        s.inputs = s.inputs.filter((x) => x !== ref);
      } else {
        s.inputs = [...s.inputs, ref];
      }
    });
  }

  function addCustomInput() {
    const clean = customInputText.trim();
    if (!clean) return;
    updateStep((s) => {
      if (s.kind !== 'skill') return;
      if (!s.inputs.includes(clean)) s.inputs = [...s.inputs, clean];
    });
    customInputText = '';
  }

  function appendPromptSnippet(snippet: string) {
    updateStep((s) => {
      if (s.kind !== 'skill') return;
      const key = s.skill ? 'instructions' : 'prompt';
      const text = s[key] ?? '';
      const sep = text && !/\s$/.test(text) ? ' ' : '';
      s[key] = text + sep + '`' + snippet + '`';
    });
  }

  function addRequiredArtifact() {
    const clean = customArtifactText.trim();
    if (!clean) return;
    updateStep((s) => {
      if (s.kind !== 'skill' && s.kind !== 'script') return;
      if (!s.required_artifacts.includes(clean)) {
        s.required_artifacts = [...s.required_artifacts, clean];
      }
    });
    customArtifactText = '';
  }

  function addGateChoice() {
    const clean = choiceInputText.trim();
    if (!clean) return;
    updateStep((s) => {
      if (s.kind !== 'gate') return;
      if (!s.choices.includes(clean)) s.choices = [...s.choices, clean];
    });
    choiceInputText = '';
  }

  function parseJsonLiteral(raw: string): unknown {
    const t = raw.trim();
    if (t === 'true') return true;
    if (t === 'false') return false;
    if (t !== '' && !Number.isNaN(Number(t))) return Number(t);
    try {
      return JSON.parse(t);
    } catch {
      return t;
    }
  }

  function modelsForProvider(providerId: string | null | undefined) {
    if (!providerId) return [];
    return cockpit.providers.find((p) => p.id === providerId)?.models ?? [];
  }

  function toggleWorktree(enabled: boolean) {
    onMutateDefinition((def) => {
      if (enabled) {
        def.worktree = def.worktree
          ? { ...def.worktree, enabled: true }
          : {
              enabled: true,
              base_ref: 'HEAD',
              fetch_before_create: false,
              branch_prefix: null,
              detached: false,
              cleanup: 'on_finish',
              ttl_hours: 24,
              force_cleanup_dirty: false,
              delete_branch_on_cleanup: false
            };
      } else {
        def.worktree = null;
      }
    });
  }

  function toggleFailureHook(enabled: boolean) {
    onMutateDefinition((def) => {
      def.on_failure = enabled ? { command: '', timeout_secs: 60 } : null;
    });
  }

  function toggleInlineTrigger(enabled: boolean) {
    onMutateDefinition((def) => {
      if (enabled) {
        const wsPath = cockpit.workspaces.find((w) => w.id === projectId)?.root_path ?? '';
        def.trigger = createDefaultTriggerDef({
          workspacePath: wsPath
        });
      } else {
        def.trigger = null;
      }
    });
  }

  function updateInlineTrigger(fn: (t: TriggerDef) => void) {
    onMutateDefinition((def) => {
      if (!def.trigger) return;
      fn(def.trigger);
    });
  }

  const skillFlags = [
    ['fresh_context', 'Fresh context'],
    ['include_diff', 'Include git diff'],
    ['captures_plan', 'Captures plan'],
    ['network', 'Network access'],
    ['side_effecting', 'Side-effecting']
  ] as const;
  const worktreeFlags = [
    ['fetch_before_create', 'Fetch first'],
    ['detached', 'Detached'],
    ['delete_branch_on_cleanup', 'Delete branch']
  ] as const;

  function patchStep<K extends WorkflowStepDef['kind']>(
    kind: K,
    patch: Partial<Omit<Extract<WorkflowStepDef, { kind: K }>, 'kind'>>
  ) {
    updateStep((s) => {
      if (s.kind === kind) Object.assign(s, patch);
    });
  }

  type OutputStep = Extract<WorkflowStepDef, { kind: 'skill' | 'script' }>;
  type FixStep = Extract<WorkflowStepDef, { kind: 'check' | 'count' }>;

  function patchOutput(kind: OutputStep['kind'], values: Partial<NonNullable<OutputStep['output']>>) {
    updateStep((s) => {
      if (s.kind === kind && s.output) Object.assign(s.output, values);
    });
  }

  const smallLabel =
    'mc-label mb-1 block text-[9.5px] text-[var(--text-muted)]';
  const fieldLabel =
    'mc-label mb-1 block text-[10px] text-[var(--text-muted)]';
  const fieldFocused =
    'mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]';
  const fieldPlain =
    'mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)]';
  const compactField =
    'mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)]';
  const shortField =
    'mc-mono w-28 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]';
  const smallFocused =
    'mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]';
  const smallPlain =
    'mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)]';
</script>

{#snippet outputEditor(step: OutputStep)}
  {@const skill = step.kind === 'skill'}
  {@const fileId = step.kind + '-out-file'}
  {@const schemaId = step.kind + '-out-schema'}
  {@const style = skill ? smallFocused : smallPlain}
  <div class="border-t border-[var(--line)] pt-3">
    <label class="flex cursor-pointer items-center justify-between gap-2">
      <span class="mc-label text-[10px] text-[var(--text-secondary)]">
        {skill ? 'STRUCTURED OUTPUT CONTRACT' : 'VALIDATE STDOUT AS OUTPUT'}
      </span>
      <input
        type="checkbox"
        checked={Boolean(step.output)}
        onchange={(e) => patchStep(step.kind, {
          output: e.currentTarget.checked
            ? { file: skill ? 'output.json' : 'result.json', schema: 'json_object' }
            : null
        })}
      />
    </label>
    {#if step.output}
      <div class="mt-2 grid grid-cols-2 gap-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
        <div>
          <label for={fileId} class={smallLabel}>FILE</label>
          <input id={fileId} type="text" value={step.output.file}
            placeholder={skill ? 'verdicts.json' : undefined} class={style}
            oninput={(e) => patchOutput(step.kind, { file: e.currentTarget.value })} />
        </div>
        <div>
          <label for={schemaId} class={smallLabel}>SCHEMA</label>
          <select id={schemaId} class={style} value={step.output.schema}
            onchange={(e) => patchOutput(step.kind, { schema: e.currentTarget.value as OutputSchema })}>
            {#each OUTPUT_SCHEMAS as opt (opt.value)}
              <option value={opt.value}>{opt.label}</option>
            {/each}
          </select>
        </div>
      </div>
    {/if}
  </div>
{/snippet}

{#snippet fixTarget(step: FixStep)}
  {@const id = step.kind + '-fix'}
  <div>
    <label for={id} class={fieldLabel}>
      {step.kind === 'check' ? 'AUTO-FIX' : 'FIX'} TARGET (EARLIER RW SKILL)
    </label>
    <select {id} value={step.fix_step} class={step.kind === 'check' ? fieldFocused : fieldPlain}
      onchange={(e) => {
        const fix_step = e.currentTarget.value;
        patchStep(step.kind, fix_step ? { fix_step } : { fix_step, max_auto_fix_attempts: 0 });
      }}>
      <option value="">— Human review only —</option>
      {#each earlierWritableSkills as st (st.id)}
        <option value={st.id}>{st.id} · {st.title}</option>
      {/each}
      {#if step.kind === 'check' && step.fix_step && !earlierWritableSkills.some((s) => s.id === step.fix_step)}
        <option value={step.fix_step}>{step.fix_step} (invalid/out-of-order)</option>
      {/if}
    </select>
  </div>
{/snippet}

{#snippet numberField(id: string, label: string, value: number, min: number, fallback: number,
  style: string, set: (n: number) => void, disabled = false, labelClass = fieldLabel)}
  <div>
    <label for={id} class={labelClass}>{label}</label>
    <input {id} {disabled} type="number" {min} {value} class={style}
      oninput={(e) => set(Math.max(min, Number(e.currentTarget.value) || fallback))} />
  </div>
{/snippet}

{#snippet retries(step: FixStep)}
  {@const check = step.kind === 'check'}
  {@render numberField(step.kind + '-retries', check ? 'MAX AUTO-FIXES' : 'MAX FIXES',
    step.max_auto_fix_attempts, 0, 0, check ? fieldFocused : compactField,
    (n) => patchStep(step.kind, { max_auto_fix_attempts: n }),
    !step.fix_step && step.max_auto_fix_attempts === 0)}
{/snippet}


<aside
  class="flex h-full w-[380px] shrink-0 flex-col border-l border-[var(--border-strong)] bg-[var(--bg-sidebar)]"
  aria-label="Workflow inspector"
>
  <div class="shrink-0 border-b border-[var(--line)] bg-[var(--bg-surface)] px-4 py-2.5">
    {#if selectedStep !== null && selectedStepIdx !== null}
      {@const meta = STEP_KIND_META[selectedStep.kind]}
      <FigurePlate
        title="FIG. 02 — STEP {String(selectedStepIdx + 1).padStart(2, '0')}"
        meta={meta.code}
        compact
      />
    {:else}
      <FigurePlate title="FIG. 02 — MISSION CONFIG" meta={scope.toUpperCase()} compact />
    {/if}
  </div>

  <div class="min-h-0 flex-1 space-y-4 overflow-y-auto px-4 py-4">
    <!-- Active issues for this selection -->
    {#if activeIssues.length > 0}
      <div class="space-y-1.5">
        {#each activeIssues as issue, i (`${issue.field}-${i}`)}
          <div
            class="rounded-[var(--radius-ctrl)] border border-l-2 px-2.5 py-2 text-[11.5px] {issue.severity === 'error'
              ? 'border-[var(--accent-red-border)] border-l-[var(--accent-red)] bg-[var(--accent-red-soft)] text-[var(--text-primary)]'
              : 'border-[var(--accent-amber-border)] border-l-[var(--accent-amber)] bg-[var(--accent-amber-soft)] text-[var(--text-primary)]'}"
          >
            <div class="flex items-start justify-between gap-2">
              <span class="leading-snug">{issue.message}</span>
              {#if issue.fix_hint === 'enable_fresh_context'}
                <button
                  type="button"
                  class="mc-mono shrink-0 rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-elevated)] px-2 py-0.5 text-[10px] font-semibold uppercase text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                  onclick={() => applyFixHint(issue)}
                >
                  FIX
                </button>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {/if}

    {#if selectedStep === null}
      <!-- ==================== WORKFLOW SETTINGS INSPECTOR ==================== -->
      <div class="space-y-3">
        <div>
          <label for="wf-id" class={fieldLabel}>
            WORKFLOW ID (FILENAME)
          </label>
          <input
            id="wf-id"
            type="text"
            value={definition.id}
            disabled={!isNew}
            oninput={(e) => {
              const val = (e.currentTarget as HTMLInputElement).value;
              onMutateDefinition((d) => {
                d.id = val;
              });
            }}
            class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] disabled:opacity-60"
          />
          {#if sourcePath}
            <p class="mc-mono mt-1 truncate text-[10px] text-[var(--text-muted)]" title={sourcePath}>
              {sourcePath}
            </p>
          {/if}
        </div>

        <div>
          <label for="wf-title" class={fieldLabel}>
            TITLE
          </label>
          <input
            id="wf-title"
            type="text"
            value={definition.title}
            oninput={(e) => {
              const val = (e.currentTarget as HTMLInputElement).value;
              onMutateDefinition((d) => {
                d.title = val;
              });
            }}
            class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          />
        </div>

        <div>
          <label for="wf-desc" class={fieldLabel}>
            DESCRIPTION
          </label>
          <textarea
            id="wf-desc"
            rows="3"
            value={definition.description}
            oninput={(e) => {
              const val = (e.currentTarget as HTMLTextAreaElement).value;
              onMutateDefinition((d) => {
                d.description = val;
              });
            }}
            class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          ></textarea>
        </div>

        <!-- Scope -->
        <div class="border-t border-[var(--line)] pt-3">
          <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">SCOPE</span>
          <div class="grid grid-cols-2 gap-1.5">
            <button
              type="button"
              disabled={!isNew}
              class="mc-mono rounded-[var(--radius-ctrl)] border px-2.5 py-1.5 text-[11px] uppercase transition-colors {scope === 'global'
                ? 'border-[var(--border-focus)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
              onclick={() => onChangeScope('global', null)}
            >
              Global
            </button>
            <button
              type="button"
              disabled={!isNew || cockpit.workspaces.length === 0}
              class="mc-mono rounded-[var(--radius-ctrl)] border px-2.5 py-1.5 text-[11px] uppercase transition-colors {scope === 'workspace'
                ? 'border-[var(--border-focus)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
              onclick={() =>
                onChangeScope(
                  'workspace',
                  workspaceId || projectId || cockpit.workspaces[0]?.id || null
                )}
            >
              Workspace
            </button>
          </div>
          {#if scope === 'workspace'}
            <select
              aria-label="Target workspace"
              disabled={!isNew}
              value={workspaceId ?? ''}
              onchange={(e) =>
                onChangeScope('workspace', (e.currentTarget as HTMLSelectElement).value || null)}
              class="mt-2 w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            >
              {#each cockpit.workspaces as ws (ws.id)}
                <option value={ws.id}>{ws.name} ({ws.root_path})</option>
              {/each}
            </select>
          {/if}
        </div>

        <!-- Git Worktree Isolation -->
        <div class="border-t border-[var(--line)] pt-3">
          <label class="flex cursor-pointer items-center justify-between gap-2">
            <span class="mc-label text-[10px] text-[var(--text-secondary)]">GIT WORKTREE ISOLATION</span>
            <input
              type="checkbox"
              checked={Boolean(definition.worktree?.enabled)}
              onchange={(e) => toggleWorktree((e.currentTarget as HTMLInputElement).checked)}
            />
          </label>
          {#if definition.worktree?.enabled}
            <div class="mt-2.5 space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
              <div class="grid grid-cols-2 gap-2">
                <div>
                  <label for="wt-base" class={smallLabel}>
                    BASE REF
                  </label>
                  <input
                    id="wt-base"
                    type="text"
                    value={definition.worktree.base_ref ?? ''}
                    oninput={(e) => {
                      const val = (e.currentTarget as HTMLInputElement).value;
                      onMutateDefinition((d) => {
                        if (d.worktree) d.worktree.base_ref = val || null;
                      });
                    }}
                    class={smallFocused}
                  />
                </div>
                <div>
                  <label for="wt-cleanup" class={smallLabel}>
                    CLEANUP
                  </label>
                  <select
                    id="wt-cleanup"
                    value={definition.worktree.cleanup ?? 'on_finish'}
                    onchange={(e) => {
                      const val = (e.currentTarget as HTMLSelectElement).value as WorktreeCleanupPolicy;
                      onMutateDefinition((d) => {
                        if (d.worktree) d.worktree.cleanup = val;
                      });
                    }}
                    class={smallFocused}
                  >
                    <option value="on_finish">on_finish</option>
                    <option value="ttl">ttl</option>
                    <option value="keep">keep</option>
                  </select>
                </div>
              </div>
              <div>
                <label for="wt-prefix" class={smallLabel}>
                  BRANCH PREFIX
                </label>
                <input
                  id="wt-prefix"
                  type="text"
                  value={definition.worktree.branch_prefix ?? ''}
                  oninput={(e) => {
                    const val = (e.currentTarget as HTMLInputElement).value;
                    onMutateDefinition((d) => {
                      if (d.worktree) d.worktree.branch_prefix = val || null;
                    });
                  }}
                  class={smallFocused}
                />
              </div>
              <div class="flex flex-wrap gap-x-4 gap-y-1.5 pt-1 text-[11.5px] text-[var(--text-secondary)]">
                {#each worktreeFlags as [key, label]}
                  <label class="flex items-center gap-1.5">
                    <input type="checkbox" checked={Boolean(definition.worktree[key])}
                      onchange={(e) => {
                        const checked = e.currentTarget.checked;
                        onMutateDefinition((d) => {
                          if (d.worktree) d.worktree[key] = checked;
                        });
                      }} />
                    <span>{label}</span>
                  </label>
                {/each}
              </div>
            </div>
          {/if}
        </div>

        <!-- Failure Hook -->
        <div class="border-t border-[var(--line)] pt-3">
          <label class="flex cursor-pointer items-center justify-between gap-2">
            <span class="mc-label text-[10px] text-[var(--text-secondary)]">ON FAILURE HOOK</span>
            <input
              type="checkbox"
              checked={Boolean(definition.on_failure)}
              onchange={(e) => toggleFailureHook((e.currentTarget as HTMLInputElement).checked)}
            />
          </label>
          {#if definition.on_failure}
            <div class="mt-2 space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
              <div>
                <label for="fail-cmd" class={smallLabel}>
                  COMMAND
                </label>
                <input
                  id="fail-cmd"
                  type="text"
                  value={definition.on_failure.command}
                  oninput={(e) => {
                    const val = (e.currentTarget as HTMLInputElement).value;
                    onMutateDefinition((d) => {
                      if (d.on_failure) d.on_failure.command = val;
                    });
                  }}
                  class={smallFocused}
                />
              </div>
              <div>
                <label for="fail-timeout" class={smallLabel}>
                  TIMEOUT (SECS)
                </label>
                <input
                  id="fail-timeout"
                  type="number"
                  min="1"
                  value={definition.on_failure.timeout_secs}
                  oninput={(e) => {
                    const n = Math.max(1, Number((e.currentTarget as HTMLInputElement).value) || 60);
                    onMutateDefinition((d) => {
                      if (d.on_failure) d.on_failure.timeout_secs = n;
                    });
                  }}
                  class={shortField}
                />
              </div>
            </div>
          {/if}
        </div>

        <!-- Inline Trigger (Global workflows only) -->
        {#if scope === 'global'}
          <div class="border-t border-[var(--line)] pt-3">
            <label class="flex cursor-pointer items-center justify-between gap-2">
              <span class="mc-label text-[10px] text-[var(--text-secondary)]">INLINE POLLING TRIGGER</span>
              <input
                type="checkbox"
                checked={Boolean(definition.trigger)}
                onchange={(e) => toggleInlineTrigger((e.currentTarget as HTMLInputElement).checked)}
              />
            </label>
            {#if definition.trigger}
              <div class="mt-2 space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
                <label class="flex items-center justify-between text-[11.5px] text-[var(--text-primary)]">
                  <span>Enabled</span>
                  <input
                    type="checkbox"
                    checked={definition.trigger.enabled}
                    onchange={(e) =>
                      updateInlineTrigger((t) => {
                        t.enabled = (e.currentTarget as HTMLInputElement).checked;
                      })}
                  />
                </label>
                <div>
                  <label for="itrig-cmd" class={smallLabel}>
                    SCRIPT COMMAND
                  </label>
                  <input
                    id="itrig-cmd"
                    type="text"
                    value={definition.trigger.command}
                    oninput={(e) => {
                      const val = (e.currentTarget as HTMLInputElement).value;
                      updateInlineTrigger((t) => {
                        t.command = val;
                      });
                    }}
                    class={smallFocused}
                  />
                </div>
                <div class="grid grid-cols-2 gap-2">
                  <div>
                    {#if definition.trigger.managed_poll_seconds != null}
                      <label for="itrig-every" class={smallLabel}>
                        MANAGED POLL
                      </label>
                      <input
                        id="itrig-every"
                        readonly
                        value={triggerInterval(definition.trigger)}
                        class={smallFocused}
                      />
                    {:else}
                      <label for="itrig-every" class={smallLabel}>
                        EVERY (MIN)
                      </label>
                      <input
                        id="itrig-every"
                        type="number"
                        min="1"
                        value={definition.trigger.every_minutes}
                        oninput={(e) => {
                          const n = Math.max(1, Number((e.currentTarget as HTMLInputElement).value) || 5);
                          updateInlineTrigger((t) => {
                            t.every_minutes = n;
                          });
                        }}
                        class={smallFocused}
                      />
                    {/if}
                  </div>
                  <div>
                    <label for="itrig-prov" class={smallLabel}>
                      PROVIDER
                    </label>
                    <select
                      id="itrig-prov" required
                      value={definition.trigger.provider}
                      onchange={(e) => {
                        const p = (e.currentTarget as HTMLSelectElement).value;
                        updateInlineTrigger((t) => {
                          t.provider = p;
                          t.model = '';
                        });
                      }}
                      class={smallFocused}
                    >
                      <option value="" disabled>Choose a provider</option>
                      {#if definition.trigger.provider && !cockpit.providers.some(p => p.id === definition.trigger?.provider)}
                        <option disabled value={definition.trigger.provider}>Unavailable provider</option>
                      {/if}
                      {#each cockpit.providers as p (p.id)}
                        <option value={p.id} disabled={!p.enabled}>{p.id}</option>
                      {/each}
                    </select>
                  </div>
                </div>
                <div>
                  <label for="itrig-model" class={smallLabel}>
                    MODEL
                  </label>
                  <input
                    id="itrig-model"
                    type="text" list="itrig-models"
                    value={definition.trigger.model}
                    oninput={(e) => {
                      const val = (e.currentTarget as HTMLInputElement).value;
                      updateInlineTrigger((t) => {
                        t.model = val;
                      });
                    }}
                    class={smallFocused}
                  />
                  <datalist id="itrig-models">
                    {#each modelsForProvider(definition.trigger.provider) as model}
                      <option value={model.model_id}></option>
                    {/each}
                  </datalist>
                </div>
                <div>
                  <label for="itrig-ws" class={smallLabel}>
                    WORKSPACE PATH
                  </label>
                  <input
                    id="itrig-ws"
                    type="text"
                    value={cockpit.workspaces.find((ws) => ws.id === definition.trigger?.workspace_id)?.root_path ?? definition.trigger.workspace_path ?? ''}
                    oninput={(e) => {
                      const val = (e.currentTarget as HTMLInputElement).value;
                      updateInlineTrigger((t) => {
                        t.workspace_id = null;
                        t.workspace_path = val || null;
                      });
                    }}
                    class={smallFocused}
                  />
                </div>
                <div class="grid grid-cols-2 gap-2 text-[12px] text-[var(--text-secondary)]">
                  <label>
                    Timeout (seconds)
                    <input class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] p-1.5"
                      type="number" min="1" value={definition.trigger.timeout_secs}
                      oninput={(e) => updateInlineTrigger((t) => { t.timeout_secs = e.currentTarget.valueAsNumber || 0; })} />
                  </label>
                  <label>
                    Max concurrent
                    <input class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] p-1.5"
                      type="number" min="1" value={definition.trigger.max_concurrent_runs}
                      oninput={(e) => updateInlineTrigger((t) => { t.max_concurrent_runs = e.currentTarget.valueAsNumber || 0; })} />
                  </label>
                </div>
                <TriggerRunSettings trigger={definition.trigger}
                  update={(patch) => updateInlineTrigger((t) => Object.assign(t, patch))} />
              </div>
            {/if}
          </div>
        {/if}
      </div>
    {:else}
      <!-- ==================== STEP INSPECTOR ==================== -->
      <!-- Common ID + Title -->
      <div class="grid grid-cols-12 gap-2.5">
        <div class="col-span-5">
          <label for="step-id" class={fieldLabel}>
            STEP ID
          </label>
          <input
            id="step-id"
            type="text"
            value={selectedStep.id}
            oninput={(e) => {
              if (selectedStepIdx !== null) {
                onRenameStepId(selectedStepIdx, (e.currentTarget as HTMLInputElement).value);
              }
            }}
            class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          />
        </div>
        <div class="col-span-7">
          <label for="step-title" class={fieldLabel}>
            TITLE
          </label>
          <input
            id="step-title"
            type="text"
            value={selectedStep.title}
            oninput={(e) => {
              const val = (e.currentTarget as HTMLInputElement).value;
              updateStep((s) => {
                s.title = val;
              });
            }}
            class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          />
        </div>
      </div>

      <!-- ========== SKILL STEP ========== -->
      {#if selectedStep.kind === 'skill'}
        {@const skillStep = selectedStep}
        <!-- Sandbox mode -->
        <div>
          <span class={fieldLabel}>SANDBOX POLICY</span>
          <div class="grid grid-cols-2 gap-1.5">
            {#each ['read_only', 'workspace_write'] as SandboxPolicy[] as sb (sb)}
              <button
                type="button"
                class="mc-mono rounded-[var(--radius-ctrl)] border px-2.5 py-1.5 text-[10.5px] uppercase transition-colors {skillStep.sandbox === sb
                  ? 'border-[var(--border-focus)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                  : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
                onclick={() =>
                  updateStep((s) => {
                    if (s.kind === 'skill') s.sandbox = sb;
                  })}
              >
                {sb === 'read_only' ? 'READ ONLY (RO)' : 'WORKSPACE WRITE (RW)'}
              </button>
            {/each}
          </div>
        </div>

        <!-- Skill Picker -->
        <div>
          <label for="skill-select" class={fieldLabel}>
            ATTACHED SKILL (OPTIONAL)
          </label>
          <select
            id="skill-select"
            value={skillStep.skill ?? ''}
            onchange={(e) => patchStep('skill', { skill: e.currentTarget.value || null })}
            class={fieldFocused}
          >
            <option value="">— Prompt only (no skill) —</option>
            {#each cockpit.skills as sk (sk.name)}
              <option value={sk.name}>{sk.name} ({sk.source})</option>
            {/each}
            {#if skillStep.skill && !cockpit.skills.some((sk) => sk.name === skillStep.skill)}
              <option value={skillStep.skill}>{skillStep.skill} (custom)</option>
            {/if}
          </select>
          {#if skillStep.skill}
            {@const matchedSkill = cockpit.skills.find((sk) => sk.name === skillStep.skill)}
            {#if matchedSkill?.description}
              <p class="mt-1 text-[11px] leading-snug text-[var(--text-muted)]">
                {matchedSkill.description}
              </p>
            {/if}
          {/if}
        </div>

        {#if skillStep.skill || skillStep.instructions}
          <div>
            <label for="skill-instructions" class={fieldLabel}>
              EXTRA INSTRUCTIONS
            </label>
            <textarea
              id="skill-instructions"
              rows="3"
              value={skillStep.instructions ?? ''}
              oninput={(e) => patchStep('skill', { instructions: e.currentTarget.value })}
              class={fieldFocused}
            ></textarea>
          </div>
        {/if}

        <!-- Prompt + quick artifact insert chips -->
        <div>
          <div class="mb-1 flex items-center justify-between gap-2">
            <label for="skill-prompt" class="mc-label text-[10px] text-[var(--text-muted)]">
              {skillStep.skill ? 'FALLBACK PROMPT' : 'PROMPT'}
            </label>
            <span class="mc-mono text-[9.5px] text-[var(--text-muted)]">
              {skillStep.prompt.length} CHARS
            </span>
          </div>
          {#if skillStep.skill}
            <p class="mb-1.5 text-[11px] leading-snug text-[var(--text-muted)]">
              Cockpit uses this prompt only if it can’t load the attached skill.
            </p>
          {/if}
          <textarea
            id="skill-prompt"
            rows="6"
            value={skillStep.prompt}
            oninput={(e) => patchStep('skill', { prompt: e.currentTarget.value })}
            class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-2 text-[11.5px] leading-relaxed text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          ></textarea>
          {#if upstreamArtifacts.length > 0}
            <div class="mt-1.5 flex flex-wrap items-center gap-1">
              <span class="mc-mono text-[9.5px] uppercase text-[var(--text-muted)]">{skillStep.skill ? 'Add to extra instructions' : 'Add to prompt'}</span>
              {#each upstreamArtifacts.slice(0, 6) as art (art.ref)}
                <button
                  type="button"
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0 text-[9.5px] text-[var(--text-secondary)] hover:border-[var(--border-focus)] hover:text-[var(--text-primary)]"
                  title="Insert the filename. Select it under Injected inputs to include its contents."
                  onclick={() => appendPromptSnippet(art.ref)}
                >
                  +{art.ref}
                </button>
              {/each}
            </div>
          {/if}
        </div>

        <!-- Upstream Inputs Picker -->
        <div class="border-t border-[var(--line)] pt-3">
          <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">
            INJECTED INPUTS ({skillStep.inputs.length})
          </span>
          <div class="flex flex-wrap gap-1.5">
            {#each upstreamArtifacts as art (art.ref)}
              {@const checked = skillStep.inputs.includes(art.ref)}
              <button
                type="button"
                class="mc-mono rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10.5px] transition-colors {checked
                  ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                  : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)]'}"
                title={art.label}
                onclick={() => toggleInputRef(art.ref)}
              >
                {checked ? '✓ ' : '+ '}{art.ref}
              </button>
            {/each}
          </div>
          {#each skillStep.inputs.filter((inp) => !upstreamArtifacts.some((a) => a.ref === inp)) as customInp (customInp)}
            <div class="mt-1.5 inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-0.5 text-[10.5px] text-[var(--accent-amber-badge)]">
              <span class="mc-mono">{customInp}</span>
              <button
                type="button"
                aria-label="Remove input {customInp}"
                onclick={() => toggleInputRef(customInp)}
              >
                <Icon name="x" size={10} />
              </button>
            </div>
          {/each}
          <div class="mt-2 flex gap-1.5">
            <input
              type="text"
              bind:value={customInputText}
              onkeydown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  addCustomInput();
                }
              }}
              class="mc-mono min-w-0 flex-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            />
            <button
              type="button"
              class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[10.5px] uppercase text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              onclick={addCustomInput}
            >
              Add
            </button>
          </div>
        </div>

        {@render outputEditor(skillStep)}

        <!-- Inline Verify Shorthand (Workspace Write) -->
        {#if skillStep.sandbox === 'workspace_write'}
          <div class="border-t border-[var(--line)] pt-3">
            <div class="mb-1 flex items-center justify-between">
              <label for="skill-verify" class="mc-label text-[10px] text-[var(--text-muted)]">
                INLINE VERIFY COMMAND
              </label>
              <button
                type="button"
                class="mc-mono text-[10px] text-[var(--accent-green)] hover:underline"
                onclick={() =>
                  updateStep((s) => {
                    if (s.kind === 'skill') s.verify = s.verify === 'auto' ? null : 'auto';
                  })}
              >
                {skillStep.verify === 'auto' ? 'Clear' : 'Use "auto"'}
              </button>
            </div>
            <input
              id="skill-verify"
              type="text"
              value={skillStep.verify ?? ''}
              oninput={(e) => patchStep('skill', { verify: e.currentTarget.value || null })}
              class={fieldFocused}
            />
          </div>
        {/if}

        <!-- Provider & Model Override -->
        <div class="grid grid-cols-2 gap-2 border-t border-[var(--line)] pt-3">
          <div>
            <label for="skill-provider" class={fieldLabel}>
              PROVIDER OVERRIDE
            </label>
            <select
              id="skill-provider"
              value={skillStep.provider ?? ''}
              onchange={(e) => {
                const val = (e.currentTarget as HTMLSelectElement).value;
                updateStep((s) => {
                  if (s.kind !== 'skill') return;
                  if (s.provider !== val) s.model = null;
                  s.provider = val || null;
                });
              }}
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            >
              <option value="">(Run default)</option>
              {#each cockpit.providers as p (p.id)}
                <option value={p.id}>{p.name}</option>
              {/each}
            </select>
          </div>
          <div>
            <label for="skill-model" class={fieldLabel}>
              MODEL OVERRIDE
            </label>
            {#if skillStep.provider && modelsForProvider(skillStep.provider).length > 0}
              <select
                id="skill-model"
                value={skillStep.model ?? ''}
                onchange={(e) => patchStep('skill', { model: e.currentTarget.value || null })}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              >
                <option value="">(Default)</option>
                {#each modelsForProvider(skillStep.provider) as m (m.model_id)}
                  <option value={m.model_id}>{m.display_name}</option>
                {/each}
              </select>
            {:else}
              <input
                id="skill-model"
                type="text"
                value={skillStep.model ?? ''}
                oninput={(e) => patchStep('skill', { model: e.currentTarget.value || null })}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              />
            {/if}
          </div>
        </div>

        <div>
          {#if retiredId(skillStep.provider) || retiredId(skillStep.model)}
            <p role="alert" class="text-xs text-[var(--accent-red)]">{selectionError}</p>
          {/if}
          <label for="skill-tier" class={fieldLabel}>
            MODEL TIER
          </label>
          <select id="skill-tier" value={skillStep.tier ?? ''}
            class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px]"
            onchange={(e) => {
              const tier = e.currentTarget.value;
              updateStep((step) => {
                if (step.kind === 'skill') {
                  step.tier = tier === 'light' || tier === 'medium' || tier === 'heavy' ? tier : null;
                }
              });
            }}
          >
            <option value="">Default</option>
            <option value="light">Light</option>
            <option value="medium">Medium</option>
            <option value="heavy">Heavy</option>
          </select>
        </div>

        <div>
          <label for="skill-provider-role" class={fieldLabel}>PROVIDER ROLE</label>
          <input
            id="skill-provider-role"
            type="text"
            placeholder="Optional, e.g. reviewer"
            value={skillStep.provider_role ?? ''}
            oninput={(e) => patchStep('skill', { provider_role: e.currentTarget.value || null })}
            class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          />
        </div>

        {#if skillStep.provider_role}
          <p class="text-[11px] leading-snug text-[var(--text-muted)]">
            Select a tier so a launch can assign this role to a provider. Without an assignment, the usual provider and model settings apply.
          </p>
        {:else if skillStep.tier && skillStep.model}
          <p class="text-[11px] leading-snug text-[var(--text-muted)]">
            The model override takes priority over the tier unless you lock the provider at launch.
          </p>
        {/if}

        <!-- Collapsible Advanced flags -->
        <div class="border-t border-[var(--line)] pt-2.5">
          <button
            type="button"
            class="mc-label flex w-full items-center justify-between text-[10px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
            onclick={() => (showAdvanced = !showAdvanced)}
          >
            <span>ADVANCED FLAGS &amp; TIMEOUT</span>
            <Icon name={showAdvanced ? 'chevron-down' : 'chevron-right'} size={12} />
          </button>

          {#if showAdvanced}
            <div class="mt-2.5 space-y-2.5 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
              <div class="grid grid-cols-2 gap-y-2 text-[11.5px] text-[var(--text-secondary)]">
                {#each skillFlags as [key, label]}
                  <label class="flex items-center gap-1.5">
                    <input type="checkbox" checked={skillStep[key]}
                      onchange={(e) => patchStep('skill', { [key]: e.currentTarget.checked })} />
                    <span>{label}</span>
                  </label>
                {/each}
              </div>

              {@render numberField('skill-timeout', 'TIMEOUT (SECS)', skillStep.timeout_secs, 1, 600, shortField,
                (n) => patchStep('skill', { timeout_secs: n }), false, smallLabel)}

              <div>
                <span class={smallLabel}>
                  REQUIRED ARTIFACTS
                </span>
                <div class="flex flex-wrap gap-1">
                  {#each skillStep.required_artifacts as art (art)}
                    <span class="mc-mono inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-code)] px-1.5 py-0 text-[10px] text-[var(--text-secondary)]">
                      {art}
                      <button
                        type="button"
                        aria-label="Remove {art}"
                        onclick={() =>
                          updateStep((s) => {
                            if (s.kind === 'skill') {
                              s.required_artifacts = s.required_artifacts.filter((x) => x !== art);
                            }
                          })}
                      >
                        <Icon name="x" size={9} />
                      </button>
                    </span>
                  {/each}
                </div>
                <div class="mt-1.5 flex gap-1.5">
                  <input
                    type="text"
                    bind:value={customArtifactText}
                    class="mc-mono min-w-0 flex-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                  <button
                    type="button"
                    class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-1 text-[10px] uppercase text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    onclick={addRequiredArtifact}
                  >
                    Add
                  </button>
                </div>
              </div>
            </div>
          {/if}
        </div>

      <!-- ========== GATE STEP ========== -->
      {:else if selectedStep.kind === 'gate'}
        {@const gateStep = selectedStep}
        {@const formMeta = GATE_FORMS.find((f) => f.value === gateStep.form)}
        <div>
          <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">GATE FORM</span>
          <div class="grid grid-cols-2 gap-1.5">
            {#each GATE_FORMS as gf (gf.value)}
              <button
                type="button"
                class="rounded-[var(--radius-ctrl)] border px-2.5 py-1.5 text-left transition-colors {gateStep.form === gf.value
                  ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--text-primary)]'
                  : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
                onclick={() =>
                  updateStep((s) => {
                    if (s.kind !== 'gate') return;
                    s.form = gf.value as GateForm;
                    if (gf.value === 'triage_list' && s.choices.length === 0) {
                      s.choices = ['fix', 'push_back', 'ignore'];
                    }
                  })}
              >
                <div class="mc-mono text-[10.5px] font-semibold uppercase">{gf.value}</div>
                <div class="text-[10.5px] text-[var(--text-muted)]">{gf.label}</div>
              </button>
            {/each}
          </div>
        </div>

        <div>
          <label for="gate-desc" class={fieldLabel}>
            DESCRIPTION (OPTIONAL)
          </label>
          <textarea
            id="gate-desc"
            rows="2"
            value={gateStep.description ?? ''}
            oninput={(e) => patchStep('gate', { description: e.currentTarget.value || null })}
            class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
          ></textarea>
        </div>

        <!-- items_from picker -->
        <div>
          <label for="gate-items-from" class={fieldLabel}>
            ITEMS FROM {gateStep.form === 'approve' ? '(OPTIONAL)' : '(REQUIRED)'}
          </label>
          <select
            id="gate-items-from"
            value={gateStep.items_from ?? ''}
            onchange={(e) => patchStep('gate', { items_from: e.currentTarget.value || null })}
            class={fieldFocused}
          >
            <option value="">— None —</option>
            {#each upstreamArtifacts as art (art.ref)}
              {@const matches =
                formMeta?.expectedSchema && art.schema === formMeta.expectedSchema}
              <option value={art.ref}>
                {matches ? '✓ ' : ''}{art.label}
              </option>
            {/each}
            {#if gateStep.items_from && !upstreamArtifacts.some((a) => a.ref === gateStep.items_from)}
              <option value={gateStep.items_from}>{gateStep.items_from} (custom)</option>
            {/if}
          </select>
        </div>

        {#if gateStep.form === 'triage_list'}
          <div>
            <span class={fieldLabel}>
              TRIAGE CHOICES
            </span>
            <div class="flex flex-wrap gap-1.5">
              {#each gateStep.choices as ch (ch)}
                <span class="mc-mono inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-0.5 text-[10.5px] text-[var(--accent-amber-badge)]">
                  {ch}
                  <button
                    type="button"
                    aria-label="Remove choice {ch}"
                    onclick={() =>
                      updateStep((s) => {
                        if (s.kind === 'gate') s.choices = s.choices.filter((x) => x !== ch);
                      })}
                  >
                    <Icon name="x" size={10} />
                  </button>
                </span>
              {/each}
            </div>
            <div class="mt-2 flex gap-1.5">
              <input
                type="text"
                bind:value={choiceInputText}
                onkeydown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    addGateChoice();
                  }
                }}
                class="mc-mono min-w-0 flex-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              />
              <button
                type="button"
                class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2.5 py-1 text-[10.5px] uppercase text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                onclick={addGateChoice}
              >
                Add
              </button>
            </div>
          </div>
        {/if}

        <!-- revise_to loop target -->
        <div>
          <label for="gate-revise" class={fieldLabel}>
            REVISE LOOP TARGET (OPTIONAL)
          </label>
          <select
            id="gate-revise"
            value={gateStep.revise_to ?? ''}
            onchange={(e) => patchStep('gate', { revise_to: e.currentTarget.value || null })}
            class={fieldFocused}
          >
            <option value="">— No revision loop —</option>
            {#each earlierRunnableSteps as st (st.id)}
              <option value={st.id}>{st.id} · {st.title} ({st.kind})</option>
            {/each}
          </select>
        </div>

        <!-- Skip When (collapsible) -->
        <div class="border-t border-[var(--line)] pt-2.5">
          <label class="flex cursor-pointer items-center justify-between">
            <span class="mc-label text-[10px] text-[var(--text-muted)]">AUTO-SKIP CONDITION</span>
            <input
              type="checkbox"
              checked={Boolean(gateStep.skip_when)}
              onchange={(e) => {
                const checked = (e.currentTarget as HTMLInputElement).checked;
                updateStep((s) => {
                  if (s.kind !== 'gate') return;
                  skipEqualsText = 'true';
                  s.skip_when = checked
                    ? {
                        source: upstreamArtifacts[2]?.ref ?? 'trigger.json',
                        field: 'empty',
                        equals: true
                      }
                    : null;
                });
              }}
            />
          </label>
          {#if gateStep.skip_when}
            <p class="mt-1 text-[11px] text-[var(--text-muted)]">
              {#if gateStep.form === 'pick_one'}
                On a match, Cockpit accepts the default or first option.
              {:else if gateStep.form === 'triage_list'}
                On a match, Cockpit accepts each item’s default or the first choice.
              {:else if gateStep.form === 'edit_text'}
                On a match, Cockpit approves the unchanged drafts.
              {:else}
                On a match, Cockpit automatically approves this step.
              {/if}
            </p>
            <div class="mt-2 space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
              <select
                aria-label="Skip condition source"
                value={gateStep.skip_when.source}
                onchange={(e) => {
                  const val = (e.currentTarget as HTMLSelectElement).value;
                  updateStep((s) => {
                    if (s.kind === 'gate' && s.skip_when) s.skip_when.source = val;
                  });
                }}
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
              >
                {#each upstreamArtifacts as art (art.ref)}
                  <option value={art.ref}>{art.ref}</option>
                {/each}
              </select>
              <div class="grid grid-cols-2 gap-2">
                <input
                  type="text"
                  aria-label="Skip field"
                  value={gateStep.skip_when.field}
                  oninput={(e) => {
                    const val = (e.currentTarget as HTMLInputElement).value;
                    updateStep((s) => {
                      if (s.kind === 'gate' && s.skip_when) s.skip_when.field = val;
                    });
                  }}
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
                />
                <input
                  type="text"
                  aria-label="Skip equals"
                  value={skipEqualsText}
                  oninput={(e) => {
                    skipEqualsText = e.currentTarget.value;
                    const parsed = parseJsonLiteral(skipEqualsText);
                    updateStep((s) => {
                      if (s.kind === 'gate' && s.skip_when) s.skip_when.equals = parsed;
                    });
                  }}
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
                />
              </div>
            </div>
          {/if}
        </div>

        <!-- Mini Gate Card Preview -->
        <div class="border-t border-[var(--line)] pt-3">
          <span class="mc-label mb-1.5 block text-[10px] text-[var(--text-muted)]">GATE PREVIEW</span>
          <div class="rounded-[var(--radius-panel)] border border-[var(--accent-amber-border)] bg-[var(--bg-surface)] p-2.5">
            <div class="flex items-center justify-between gap-2 border-b border-[var(--line-muted)] pb-1.5">
              <span class="mc-mono text-[10px] font-semibold uppercase text-[var(--accent-amber-badge)]">
                HOLD · {gateStep.form.toUpperCase()}
              </span>
              <span class="nasa-title truncate text-[12px] text-[var(--text-primary)]">
                {gateStep.title || 'Gate'}
              </span>
            </div>
            <div class="mt-2 space-y-1.5 text-[11px] text-[var(--text-secondary)]">
              {#if gateStep.description}
                <p class="text-[11px] text-[var(--text-muted)]">{gateStep.description}</p>
              {/if}
              {#if gateStep.form === 'triage_list' || gateStep.form === 'pick_one'}
                <div class="flex flex-wrap gap-1">
                  {#each gateStep.choices as choice (choice)}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1 text-[9px] uppercase">
                      {choice}
                    </span>
                  {/each}
                </div>
              {/if}
              <div class="flex gap-1.5 pt-1">
                <span class="mc-mono rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2 py-0.5 text-[9.5px] font-semibold uppercase text-[var(--btn-primary-text)]">
                  Approve
                </span>
                {#if gateStep.revise_to}
                  <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[9.5px] uppercase text-[var(--text-secondary)]">
                    Revise → {gateStep.revise_to}
                  </span>
                {/if}
              </div>
            </div>
          </div>
        </div>

      <!-- ========== CHECK STEP ========== -->
      {:else if selectedStep.kind === 'check'}
        {@const checkStep = selectedStep}
        <div>
          <div class="mb-1 flex items-center justify-between">
            <label for="check-cmd" class="mc-label text-[10px] text-[var(--text-muted)]">
              COMMAND
            </label>
            <button
              type="button"
              class="mc-mono text-[10px] text-[var(--accent-green)] hover:underline"
              onclick={() =>
                updateStep((s) => {
                  if (s.kind === 'check') s.command = 'auto';
                })}
            >
              Set "auto"
            </button>
          </div>
          <input
            id="check-cmd"
            type="text"
            value={checkStep.command}
            oninput={(e) => patchStep('check', { command: e.currentTarget.value })}
            class={fieldFocused}
          />
        </div>

        {@render fixTarget(checkStep)}

        <div class="grid grid-cols-2 gap-2.5">
          {@render retries(checkStep)}
          {@render numberField('check-timeout', 'TIMEOUT (SECS)', checkStep.timeout_secs, 1, 300, fieldFocused,
            (n) => patchStep('check', { timeout_secs: n }))}
        </div>

        <label class="flex items-center gap-2 text-[12px] text-[var(--text-secondary)]">
          <input
            type="checkbox"
            checked={checkStep.skipped}
            onchange={(e) => patchStep('check', { skipped: e.currentTarget.checked })}
          />
          <span>Skip by default</span>
        </label>

      <!-- ========== SCRIPT STEP ========== -->
      {:else if selectedStep.kind === 'script'}
        {@const scriptStep = selectedStep}
        <div>
          <label for="script-cmd" class={fieldLabel}>
            COMMAND
          </label>
          <textarea
            id="script-cmd"
            rows="3"
            value={scriptStep.command}
            oninput={(e) => patchStep('script', { command: e.currentTarget.value })}
            class={fieldFocused}
          ></textarea>
        </div>

        {@render outputEditor(scriptStep)}

        <div class="grid grid-cols-2 gap-2.5">
          <div>
            <label for="script-stdout" class={fieldLabel}>
              CAPTURE STDOUT AS
            </label>
            <input
              id="script-stdout"
              type="text"
              value={scriptStep.capture_stdout_as ?? ''}
              oninput={(e) => patchStep('script', { capture_stdout_as: e.currentTarget.value || null })}
              class={compactField}
            />
          </div>
          {@render numberField('script-timeout', 'TIMEOUT (SECS)', scriptStep.timeout_secs, 1, 120, compactField,
            (n) => patchStep('script', { timeout_secs: n }))}
        </div>

        <div>
          <label for="script-revise" class={fieldLabel}>
            REVISE TO ON FAILURE (OPTIONAL)
          </label>
          <select
            id="script-revise"
            value={scriptStep.revise_to ?? ''}
            onchange={(e) => patchStep('script', { revise_to: e.currentTarget.value || null })}
            class={fieldPlain}
          >
            <option value="">— None —</option>
            {#each earlierRunnableSteps as st (st.id)}
              <option value={st.id}>{st.id} · {st.title}</option>
            {/each}
          </select>
        </div>

        <label class="flex items-center gap-2 text-[12px] text-[var(--text-secondary)]">
          <input
            type="checkbox"
            checked={scriptStep.side_effecting}
            onchange={(e) => patchStep('script', { side_effecting: e.currentTarget.checked })}
          />
          <span>Side-effecting (marks run unknown on crash)</span>
        </label>

      <!-- ========== COUNT STEP ========== -->
      {:else if selectedStep.kind === 'count'}
        {@const countStep = selectedStep}
        <div class="grid grid-cols-2 gap-2.5">
          <div>
            <label for="count-src" class={fieldLabel}>
              SOURCE STEP
            </label>
            <select
              id="count-src"
              value={countStep.source_step}
              onchange={(e) => {
                const val = (e.currentTarget as HTMLSelectElement).value;
                const src = earlierRunnableSteps.find((st) => st.id === val);
                updateStep((s) => {
                  if (s.kind !== 'count') return;
                  s.source_step = val;
                  if (src && (src.kind === 'skill' || src.kind === 'script') && src.output?.file) {
                    s.file = src.output.file;
                  }
                });
              }}
              class={compactField}
            >
              <option value="">— Select step —</option>
              {#each earlierRunnableSteps as st (st.id)}
                <option value={st.id}>{st.id}</option>
              {/each}
            </select>
          </div>
          <div>
            <label for="count-file" class={fieldLabel}>
              JSON FILE
            </label>
            <input
              id="count-file"
              type="text"
              value={countStep.file}
              oninput={(e) => patchStep('count', { file: e.currentTarget.value })}
              class={compactField}
            />
          </div>
        </div>

        <div class="grid grid-cols-3 gap-2">
          <div>
            <label for="count-field" class={fieldLabel}>
              ARRAY FIELD
            </label>
            <input
              id="count-field"
              type="text"
              value={countStep.items_field}
              oninput={(e) => patchStep('count', { items_field: e.currentTarget.value })}
              class={compactField}
            />
          </div>
          {@render numberField('count-max', 'MAX COUNT', countStep.max_count, 0, 0, compactField,
            (n) => patchStep('count', { max_count: n }))}
          {@render retries(countStep)}
        </div>

        {@render fixTarget(countStep)}

        <!-- Optional Filter -->
        <div class="border-t border-[var(--line)] pt-2.5">
          <label class="flex cursor-pointer items-center justify-between">
            <span class="mc-label text-[10px] text-[var(--text-muted)]">ITEM FILTER</span>
            <input
              type="checkbox"
              checked={Boolean(countStep.filter)}
              onchange={(e) => {
                const checked = (e.currentTarget as HTMLInputElement).checked;
                filterInText = checked ? BLOCKING_SEVERITIES.join(', ') : '';
                updateStep((s) => {
                  if (s.kind !== 'count') return;
                  s.filter = checked ? { field: 'severity', in: [...BLOCKING_SEVERITIES] } : null;
                });
              }}
            />
          </label>
          {#if countStep.filter}
            <div class="mt-2 space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] p-2.5">
              <div>
                <label for="flt-field" class={smallLabel}>
                  FIELD NAME
                </label>
                <input
                  id="flt-field"
                  type="text"
                  value={countStep.filter.field}
                  oninput={(e) => {
                    const val = (e.currentTarget as HTMLInputElement).value;
                    updateStep((s) => {
                      if (s.kind === 'count' && s.filter) s.filter.field = val;
                    });
                  }}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
                />
              </div>
              <div>
                <label for="flt-in" class={smallLabel}>
                  MATCH VALUES (COMMA SEPARATED)
                </label>
                <input
                  id="flt-in"
                  type="text"
                  value={filterInText}
                  oninput={(e) => {
                    filterInText = e.currentTarget.value;
                    const vals = filterInText
                      .split(',')
                      .map((v) => v.trim())
                      .filter(Boolean);
                    updateStep((s) => {
                      if (s.kind === 'count' && s.filter) {
                        s.filter.in = vals.length > 0 ? vals : null;
                      }
                    });
                  }}
                  class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
                />
              </div>
            </div>
          {/if}
        </div>
      {/if}
    {/if}
  </div>
</aside>
