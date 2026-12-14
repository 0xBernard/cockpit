<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import Icon from '$lib/components/Icon.svelte';
  import TitleBlockRail from '$lib/components/TitleBlockRail.svelte';
  import WormWordmark from '$lib/components/WormWordmark.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import { filterWorkflows } from '$lib/utils/workflows';
  import type {
    TriggerDetail,
    WorkflowDefinition,
    WorkflowStepKind,
    WorkflowSummary,
    WorkflowValidationIssue
  } from '$lib/types/cockpit';
  import FlightPlanCanvas from './FlightPlanCanvas.svelte';
  import StepInspector from './StepInspector.svelte';
  import TriggerEditorPanel from './TriggerEditorPanel.svelte';
  import WorkflowSearch from './WorkflowSearch.svelte';
  import {
    createDefaultStep,
    createDefaultTriggerDef,
    nextStepId,
    slugifyWorkflowId,
    WORKFLOW_TEMPLATES
  } from './workflowTemplates';

  type RailTab = 'workflows' | 'triggers';
  type EditorMode = 'schematic' | 'split' | 'toml';

  let railTab = $state<RailTab>('workflows');
  let editorMode = $state<EditorMode>('schematic');
  let filterWorkspaceId = $state<string>(
    cockpit.editingWorkflowTarget?.workspaceId ?? cockpit.activeWorkspace?.id ?? cockpit.workspaces[0]?.id ?? ''
  );

  // Reclaim the navigation column for Split on laptop displays. Restore the
  // user's sidebar preference when leaving Split, resizing or closing the editor.
  $effect(() => {
    if (editorMode !== 'split' || railTab !== 'workflows') return;
    const compact = window.matchMedia('(max-width: 1540px)');
    const previous = untrack(() => cockpit.sidebarCollapsed);
    const resize = () => { cockpit.sidebarCollapsed = compact.matches || previous; };
    resize();
    compact.addEventListener('change', resize);
    return () => {
      compact.removeEventListener('change', resize);
      cockpit.sidebarCollapsed = previous;
    };
  });

  // Active workflow editor state
  let definition = $state<WorkflowDefinition | null>(null);
  let rawToml = $state('');
  let tomlEditedDirectly = $state(false);
  let activeScope = $state<'global' | 'workspace'>('global');
  let activeWorkspaceId = $state<string | null>(null);
  let activeSourcePath = $state<string | null>(null);
  let savedWorkflowId = $state<string | null>(null);
  let isNewWorkflow = $state(false);
  let selectedStepIdx = $state<number | null>(null);
  let issues = $state<WorkflowValidationIssue[]>([]);
  let dirty = $state(false);
  let loadingWorkflow = $state(false);
  let changingProject = $state(false);
  let savingWorkflow = $state(false);
  let validating = $state(false);
  let showFaultsPopover = $state(false);
  let confirmDeleteKey = $state<string | null>(null);

  // New-workflow template drawer
  let creatingWorkflow = $state(false);
  let newWfTemplateKey = $state(WORKFLOW_TEMPLATES[0].key);
  let newWfId = $state('');
  let newWfScope = $state<'global' | 'workspace'>('global');

  // Active trigger editor state
  let selectedTriggerId = $state<string | null>(null);
  let activeTriggerDetail = $state<TriggerDetail | null>(null);
  let isNewTrigger = $state(false);

  let triggerDirty = $state(false);
  let triggerSaving = $state(false);
  let loadingTrigger = $state(false);
  let launching = $state(false);
  let pendingDiscard: (() => void) | null = null;
  let discardDialog: HTMLDialogElement;
  let discardLabel = $state('');
  let loadSeq = 0;
  let triggerSeq = 0;
  let validateTimer: ReturnType<typeof setTimeout> | null = null;
  let validateSeq = 0;

  let errorIssues = $derived(issues.filter((i) => i.severity === 'error'));
  let warningIssues = $derived(issues.filter((i) => i.severity !== 'error'));

  let workflowQuery = $state('');
  let filteredWorkflows = $derived(filterWorkflows(cockpit.workflows, workflowQuery));
  let globalWorkflows = $derived(filteredWorkflows.filter((w) => w.scope !== 'workspace'));
  let workspaceWorkflows = $derived(filteredWorkflows.filter((w) => w.scope === 'workspace'));

  let activeWorkspaceName = $derived(
    activeWorkspaceId
      ? (cockpit.workspaces.find((w) => w.id === activeWorkspaceId)?.name ?? activeWorkspaceId)
      : null
  );

  let selectedTriggerSummary = $derived(
    selectedTriggerId
      ? (cockpit.triggers.find((t) => t.trigger_id === selectedTriggerId) ?? null)
      : null
  );

  // Keep workflow edits while inspecting triggers. Ask before replacing either draft.
  function confirmDiscard(label: string, proceed: () => void) {
    if (discardDialog.open) return;
    discardLabel = label;
    pendingDiscard = proceed;
    discardDialog.showModal();
  }

  $effect(() => {
    if (savingWorkflow || triggerSaving) {
      cockpit.workflowExitGuard = () => cockpit.pushToast('Wait for Save to finish.', 'info');
    } else if (dirty || triggerDirty) {
      const label = dirty && triggerDirty ? 'workflow and trigger' : dirty ? 'workflow' : 'trigger';
      cockpit.workflowExitGuard = (proceed) => confirmDiscard(label, proceed);
    } else {
      cockpit.workflowExitGuard = null;
    }
    return () => { cockpit.workflowExitGuard = null; };
  });

  function showWorkflows() {
    if (triggerDirty) {
      confirmDiscard('trigger', () => {
        triggerDirty = false;
        if (isNewTrigger) {
          isNewTrigger = false;
          activeTriggerDetail = null;
          selectedTriggerId = null;
        }
        railTab = 'workflows';
      });
    } else {
      railTab = 'workflows';
    }
  }

  function wfKey(wf: WorkflowSummary): string {
    return `${wf.scope ?? 'global'}:${wf.workspace_id ?? ''}:${wf.id}`;
  }

  function isWfSelected(wf: WorkflowSummary): boolean {
    if (!definition || isNewWorkflow) return false;
    return (
      savedWorkflowId === wf.id &&
      activeScope === (wf.scope === 'workspace' ? 'workspace' : 'global') &&
      (activeWorkspaceId ?? null) === (wf.workspace_id ?? null)
    );
  }

  async function refreshInventory() {
    return cockpit.refreshWorkflowsAndSkills(filterWorkspaceId || null);
  }

  async function changeProject(next: string, discard = false) {
    if (filterWorkspaceId === next) return;
    const closingLocalPlan = definition && activeScope === 'workspace' && activeWorkspaceId !== next;
    if (closingLocalPlan && dirty && !discard) {
      confirmDiscard('workflow', () => void changeProject(next, true));
      return;
    }
    changingProject = true;
    try {
      if (!(await cockpit.refreshWorkflowsAndSkills(next || null))) return;
      filterWorkspaceId = next;
      workflowQuery = '';
      if (closingLocalPlan) {
        cancelValidation();
        savedWorkflowId = null;
        activeSourcePath = null;
        activeWorkspaceId = null;
        definition = null;
        rawToml = '';
        issues = [];
        dirty = false;
        isNewWorkflow = false;
        tomlEditedDirectly = false;
      }
    } finally {
      changingProject = false;
    }
  }

  async function loadWorkflow(
    id: string,
    scope: 'global' | 'workspace' = 'global',
    workspaceId: string | null = null,
    discard = false,
    showSettings = false
  ) {
    if (dirty && !discard) {
      confirmDiscard('workflow', () => void loadWorkflow(id, scope, workspaceId, true, showSettings));
      return;
    }
    const seq = ++loadSeq;
    railTab = 'workflows';
    creatingWorkflow = false;
    confirmDeleteKey = null;
    showFaultsPopover = false;

    if (!cockpit.isDesktop) {
      savedWorkflowId = id;
      const tpl = WORKFLOW_TEMPLATES[0].build(id);
      definition = tpl;
      rawToml = '';
      activeScope = scope;
      activeWorkspaceId = workspaceId;
      activeSourcePath = null;
      isNewWorkflow = false;
      selectedStepIdx = tpl.steps.length > 0 ? 0 : null;
      issues = [];
      dirty = false;
      tomlEditedDirectly = false;
      return;
    }

    loadingWorkflow = true;
    try {
      const detail = await transport.getWorkflow(id, { scope, workspaceId });
      if (seq !== loadSeq) return;
      cancelValidation();
      savedWorkflowId = detail.id;
      definition = detail.definition;
      rawToml = detail.raw_toml;
      activeScope = detail.scope === 'workspace' ? 'workspace' : 'global';
      activeWorkspaceId = detail.workspace_id ?? null;
      activeSourcePath = detail.source;
      isNewWorkflow = false;
      selectedStepIdx = !showSettings && detail.definition.steps.length > 0 ? 0 : null;
      issues = detail.issues;
      dirty = false;
      tomlEditedDirectly = false;
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      if (seq === loadSeq) loadingWorkflow = false;
    }
  }

  function startNewWorkflow(templateKey: string, requestedId: string, scope: 'global' | 'workspace', discard = false) {
    if (dirty && !discard) {
      confirmDiscard('workflow', () => startNewWorkflow(templateKey, requestedId, scope, true));
      return;
    }
    if (scope === 'workspace' && !filterWorkspaceId) {
      cockpit.pushToast('Select a project before creating a workspace workflow.', 'warning');
      return;
    }
    ++loadSeq;
    loadingWorkflow = false;
    savedWorkflowId = null;
    const tpl = WORKFLOW_TEMPLATES.find((t) => t.key === templateKey) ?? WORKFLOW_TEMPLATES[0];
    const baseId = slugifyWorkflowId(requestedId) || tpl.key;
    let candidate = baseId;
    let n = 2;
    while (cockpit.workflows.some((w) => w.id === candidate)) {
      candidate = `${baseId}-${n}`;
      n += 1;
    }

    const wsId = scope === 'workspace' ? filterWorkspaceId || null : null;
    const def = tpl.build(candidate);
    railTab = 'workflows';
    creatingWorkflow = false;
    definition = def;
    rawToml = '';
    activeScope = scope;
    activeWorkspaceId = wsId;
    activeSourcePath = null;
    isNewWorkflow = true;
    selectedStepIdx = null;
    issues = [];
    dirty = true;
    tomlEditedDirectly = false;
    scheduleValidation('definition');
  }

  async function duplicateWorkflow(wf: WorkflowSummary, discard = false) {
    if (!cockpit.isDesktop) return;
    if (dirty && !discard) {
      confirmDiscard('workflow', () => void duplicateWorkflow(wf, true));
      return;
    }
    const seq = ++loadSeq;
    loadingWorkflow = true;
    try {
      const detail = await transport.getWorkflow(wf.id, {
        scope: wf.scope === 'workspace' ? 'workspace' : 'global',
        workspaceId: wf.workspace_id ?? null
      });
      if (seq !== loadSeq) return;
      savedWorkflowId = null;
      let copyId = `${wf.id}-copy`;
      let n = 2;
      while (cockpit.workflows.some((w) => w.id === copyId)) {
        copyId = `${wf.id}-copy-${n}`;
        n += 1;
      }
      const cloned: WorkflowDefinition = structuredClone(detail.definition);
      cloned.id = copyId;
      cloned.title = `${cloned.title} (Copy)`;
      definition = cloned;
      rawToml = detail.raw_toml;
      activeScope = detail.scope === 'workspace' ? 'workspace' : 'global';
      activeWorkspaceId = detail.workspace_id ?? null;
      activeSourcePath = null;
      isNewWorkflow = true;
      selectedStepIdx = null;
      dirty = true;
      tomlEditedDirectly = false;
      scheduleValidation('definition');
      cockpit.pushToast(`Duplicated "${wf.id}" as unsaved draft "${copyId}".`, 'info');
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      if (seq === loadSeq) loadingWorkflow = false;
    }
  }

  async function deleteWorkflow(wf: WorkflowSummary, discard = false) {
    if (!cockpit.isDesktop) return;
    if (isWfSelected(wf) && dirty && !discard) {
      confirmDiscard('workflow', () => void deleteWorkflow(wf, true));
      return;
    }
    savingWorkflow = true;
    const scope = wf.scope === 'workspace' ? 'workspace' : 'global';
    try {
      await transport.deleteWorkflow(wf.id, { scope, workspaceId: wf.workspace_id ?? null });
      cockpit.pushToast(`Deleted workflow "${wf.id}".`, 'info');
      confirmDeleteKey = null;
      const wasSelected = isWfSelected(wf);
      const refreshed = await refreshInventory();
      if (wasSelected) {
        cancelValidation();
        savedWorkflowId = null;
        dirty = false;
        const next = refreshed && cockpit.workflows[0];
        if (next) {
          await loadWorkflow(
            next.id,
            next.scope === 'workspace' ? 'workspace' : 'global',
            next.workspace_id ?? null
          );
        } else {
          definition = null;
          rawToml = '';
          issues = [];
          dirty = false;
        }
      }
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      savingWorkflow = false;
    }
  }

  // Invalidate on edit, not after the debounce. An older response must never replace
  // a newer keystroke or the definition of a different workflow.
  function cancelValidation() {
    ++validateSeq;
    if (validateTimer) clearTimeout(validateTimer);
    validateTimer = null;
    validating = false;
  }

  function scheduleValidation(source: 'definition' | 'raw_toml') {
    cancelValidation();
    if (!cockpit.isDesktop) return;
    validating = true;
    validateTimer = setTimeout(() => void runValidation(source), 240);
  }

  async function runValidation(source: 'definition' | 'raw_toml', format = false): Promise<boolean> {
    cancelValidation();
    if (!cockpit.isDesktop) return true;
    if (!definition) return false;
    const seq = validateSeq;
    validating = true;
    try {
      const res = await transport.validateWorkflow({
        ...(source === 'raw_toml' ? { raw_toml: rawToml } : { definition, source_toml: rawToml }),
        base_provider: cockpit.activeProvider?.id ?? null
      });
      if (seq !== validateSeq) return false;
      issues = res.issues;
      if (source === 'raw_toml' && res.definition) {
        definition = res.definition;
        if (selectedStepIdx !== null && selectedStepIdx >= definition.steps.length) {
          selectedStepIdx = definition.steps.length ? definition.steps.length - 1 : null;
        }
        if (savedWorkflowId && definition.id.trim() !== savedWorkflowId) {
          issues = [...issues, { field: 'id', severity: 'error',
            message: 'The ID of a saved workflow cannot change. Duplicate it to use a new ID.' }];
          return false;
        }
      }
      if ((source === 'definition' || format) && res.formatted_toml) {
        if (format && rawToml !== res.formatted_toml) dirty = true;
        rawToml = res.formatted_toml;
      }
      return res.valid;
    } catch (error) {
      if (seq === validateSeq) issues = [{ severity: 'error', field: source, message: String(error) }];
      return false;
    } finally {
      if (seq === validateSeq) validating = false;
    }
  }

  let visualLocked = $derived(tomlEditedDirectly &&
    (validating || errorIssues.some((issue) => issue.field === 'raw_toml' || issue.field === 'id')));

  function mutateDefinition(mutator: (def: WorkflowDefinition) => void) {
    if (!definition || visualLocked || savingWorkflow) return;
    const next = structuredClone($state.snapshot(definition));
    mutator(next);
    definition = next;
    dirty = true;
    tomlEditedDirectly = false;
    scheduleValidation('definition');
  }

  function handleRenameStepId(idx: number, nextIdRaw: string) {
    if (!definition) return;
    const oldId = definition.steps[idx]?.id;
    mutateDefinition((def) => {
      const step = def.steps[idx];
      if (!step) return;
      step.id = nextIdRaw;
      if (!oldId || !oldId.trim() || oldId === nextIdRaw || !nextIdRaw.trim()) return;
      const oldPrefix = `${oldId}/`;
      const newPrefix = `${nextIdRaw}/`;
      // Keep downstream artifact & loop references synchronized when renaming a step.
      for (let i = idx + 1; i < def.steps.length; i++) {
        const s = def.steps[i];
        if (s.kind === 'skill') {
          s.inputs = s.inputs.map((inp) =>
            inp.startsWith(oldPrefix) ? `${newPrefix}${inp.slice(oldPrefix.length)}` : inp
          );
        } else if (s.kind === 'gate') {
          if (s.revise_to === oldId) s.revise_to = nextIdRaw;
          if (s.items_from?.startsWith(oldPrefix)) {
            s.items_from = `${newPrefix}${s.items_from.slice(oldPrefix.length)}`;
          }
          if (s.skip_when?.source.startsWith(oldPrefix)) {
            s.skip_when.source = `${newPrefix}${s.skip_when.source.slice(oldPrefix.length)}`;
          }
        } else if (s.kind === 'check') {
          if (s.fix_step === oldId) s.fix_step = nextIdRaw;
        } else if (s.kind === 'script') {
          if (s.revise_to === oldId) s.revise_to = nextIdRaw;
        } else if (s.kind === 'count') {
          if (s.source_step === oldId) s.source_step = nextIdRaw;
          if (s.fix_step === oldId) s.fix_step = nextIdRaw;
        }
      }
    });
  }

  function handleInsertStep(atIdx: number, kind: WorkflowStepKind) {
    if (!definition) return;
    mutateDefinition((def) => {
      const step = createDefaultStep(kind, def.steps, atIdx);
      def.steps.splice(atIdx, 0, step);
    });
    selectedStepIdx = atIdx;
  }

  function handleDeleteStep(idx: number) {
    if (!definition) return;
    mutateDefinition((def) => {
      def.steps.splice(idx, 1);
    });
    if (selectedStepIdx === idx) {
      selectedStepIdx = definition.steps.length > 0 ? Math.max(0, idx - 1) : null;
    } else if (selectedStepIdx !== null && selectedStepIdx > idx) {
      selectedStepIdx -= 1;
    }
  }

  function handleDuplicateStep(idx: number) {
    if (!definition) return;
    mutateDefinition((def) => {
      const orig = def.steps[idx];
      if (!orig) return;
      const copy = structuredClone(orig);
      copy.id = nextStepId(def.steps, orig.kind);
      copy.title = `${orig.title} (Copy)`;
      def.steps.splice(idx + 1, 0, copy);
    });
    selectedStepIdx = idx + 1;
  }

  function handleMoveStep(fromIdx: number, toIdx: number) {
    if (!definition || fromIdx === toIdx) return;
    if (toIdx < 0 || toIdx >= definition.steps.length) return;
    mutateDefinition((def) => {
      const [moved] = def.steps.splice(fromIdx, 1);
      if (moved) def.steps.splice(toIdx, 0, moved);
    });
    if (selectedStepIdx === fromIdx) {
      selectedStepIdx = toIdx;
    } else if (selectedStepIdx !== null) {
      if (fromIdx < selectedStepIdx && toIdx >= selectedStepIdx) selectedStepIdx -= 1;
      else if (fromIdx > selectedStepIdx && toIdx <= selectedStepIdx) selectedStepIdx += 1;
    }
  }

  async function switchEditorMode(nextMode: EditorMode) {
    if (nextMode === editorMode) return;
    if (tomlEditedDirectly && nextMode === 'schematic') {
      if (!(await runValidation('raw_toml'))) {
        cockpit.pushToast('Resolve TOML errors before switching to Schematic.', 'warning');
        return;
      }
    } else if (!tomlEditedDirectly && nextMode !== 'schematic' && definition && (!rawToml || validating)) {
      await runValidation('definition');
      if (validating || !rawToml) return;
    }
    editorMode = nextMode;
  }

  async function saveCurrentWorkflow(): Promise<boolean> {
    if (!definition || savingWorkflow) return false;
    if (!cockpit.isDesktop) {
      cockpit.pushToast('Launch Cockpit desktop app to save workflows to disk.', 'warning');
      return false;
    }
    if (loadingWorkflow || changingProject) return false;
    savingWorkflow = true;
    try {
      // The source remains authoritative in Split and after changing views.
      if (tomlEditedDirectly && !(await runValidation('raw_toml'))) {
        showFaultsPopover = true;
        return false;
      }
      cancelValidation();
      const cleanId = savedWorkflowId ?? definition.id.trim();
      if (!cleanId || definition.id.trim() !== cleanId) {
        cockpit.pushToast('Choose a unique ID for a new workflow. Saved IDs cannot change.', 'warning');
        selectedStepIdx = null;
        return false;
      }
      const saved = await transport.saveWorkflow(cleanId, {
        scope: activeScope,
        workspace_id: activeScope === 'workspace' ? activeWorkspaceId : null,
        create_only: isNewWorkflow,
        ...(tomlEditedDirectly || (!dirty && rawToml) ? { raw_toml: rawToml } : { definition, source_toml: rawToml })
      });
      savedWorkflowId = saved.id;
      definition = saved.definition;
      rawToml = saved.raw_toml;
      activeScope = saved.scope === 'workspace' ? 'workspace' : 'global';
      activeWorkspaceId = saved.workspace_id ?? null;
      activeSourcePath = saved.source;
      isNewWorkflow = false;
      issues = saved.issues;
      dirty = false;
      tomlEditedDirectly = false;
      if (activeWorkspaceId) filterWorkspaceId = activeWorkspaceId;
      await refreshInventory();
      cockpit.pushToast(`Saved workflow "${saved.id}".`, 'success');
      return true;
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
      await runValidation(tomlEditedDirectly ? 'raw_toml' : 'definition');
      return false;
    } finally {
      savingWorkflow = false;
    }
  }

  async function handleRunNow() {
    if (!definition || launching || loadingWorkflow || changingProject) return;
    const workspaceId = activeScope === 'workspace' ? activeWorkspaceId : filterWorkspaceId;
    if (!workspaceId) {
      cockpit.pushToast('Choose a project in the workflow filter before running.', 'warning');
      return;
    }
    launching = true;
    try {
      if ((dirty || isNewWorkflow) && !(await saveCurrentWorkflow())) return;
      // Let Svelte release the editor exit guard after a successful save.
      await tick();
      await cockpit.openWorkflowLauncher({ id: definition.id, scope: activeScope, workspaceId });
    } finally {
      launching = false;
    }
  }

  function jumpToIssue(issue: WorkflowValidationIssue) {
    showFaultsPopover = false;
    if (!definition) return;
    if (!issue.step_id) {
      selectedStepIdx = null;
      return;
    }
    const idx = definition.steps.findIndex((s) => s.id === issue.step_id);
    if (idx >= 0) selectedStepIdx = idx;
  }

  // Trigger rail helpers
  async function loadTrigger(triggerId: string, discard = false) {
    if (triggerDirty && !discard) {
      confirmDiscard('trigger', () => void loadTrigger(triggerId, true));
      return;
    }
    railTab = 'triggers';
    if (!cockpit.isDesktop) return;
    const seq = ++triggerSeq;
    loadingTrigger = true;
    try {
      const detail = await transport.getTrigger(triggerId);
      if (seq !== triggerSeq) return;
      selectedTriggerId = triggerId;
      isNewTrigger = false;
      triggerDirty = false;
      activeTriggerDetail = detail;
    } catch (error: unknown) {
      cockpit.pushToast(String(error), 'error');
    } finally {
      if (seq === triggerSeq) loadingTrigger = false;
    }
  }

  function startNewTrigger(discard = false) {
    if (triggerDirty && !discard) {
      confirmDiscard('trigger', () => startNewTrigger(true));
      return;
    }
    ++triggerSeq;
    loadingTrigger = false;
    triggerDirty = true;
    railTab = 'triggers';
    const wsPath =
      cockpit.workspaces.find((w) => w.id === filterWorkspaceId)?.root_path ?? '';
    const prov = cockpit.activeProvider?.id ?? cockpit.providers[0]?.id ?? 'claude';
    const mod = cockpit.activeModel?.model_id ?? cockpit.providers[0]?.models[0]?.model_id ?? '';
    const firstWf = definition && !isNewWorkflow && cockpit.workflows.some(isWfSelected)
      ? savedWorkflowId : null;

    let id = 'new-trigger';
    let n = 2;
    while (cockpit.triggers.some((t) => t.trigger_id === id)) {
      id = `new-trigger-${n}`;
      n += 1;
    }

    selectedTriggerId = id;
    isNewTrigger = true;
    activeTriggerDetail = {
      trigger_id: id,
      title: 'New Polling Trigger',
      workflow_id: firstWf ?? null,
      source: '',
      is_inline: false,
      trigger: createDefaultTriggerDef({
        workspacePath: wsPath,
        provider: prov,
        model: mod,
        allowedWorkflows: firstWf ? [firstWf] : []
      }),
      raw_toml: ''
    };
  }

  onMount(() => {
    void (async () => {
      const target = cockpit.editingWorkflowTarget;
      cockpit.editingWorkflowTarget = null;
      if (!(await refreshInventory()) || loadSeq || railTab !== 'workflows') return;
      if (target) {
        await loadWorkflow(target.id, target.scope, target.workspaceId ?? null);
      } else if (cockpit.workflows.length > 0) {
        const first = cockpit.workflows[0];
        await loadWorkflow(
          first.id,
          first.scope === 'workspace' ? 'workspace' : 'global',
          first.workspace_id ?? null
        );
      }
    })();

    const onKeydown = (e: KeyboardEvent) => {
      if (discardDialog.open || changingProject || launching) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        if (railTab === 'workflows' && definition) {
          e.preventDefault();
          void saveCurrentWorkflow();
        }
      }
    };
    const beforeUnload = (event: BeforeUnloadEvent) => {
      if (!dirty && !triggerDirty) return;
      event.preventDefault();
      event.returnValue = true;
    };
    window.addEventListener('beforeunload', beforeUnload);
    window.addEventListener('keydown', onKeydown);
    return () => {
      window.removeEventListener('beforeunload', beforeUnload);
      window.removeEventListener('keydown', onKeydown);
    };
  });

  onDestroy(() => {
    ++loadSeq;
    ++triggerSeq;
    cancelValidation();
  });
</script>

<dialog
  bind:this={discardDialog}
  aria-labelledby="discard-heading"
  class="m-auto max-w-sm rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-5 text-[var(--text-primary)] backdrop:bg-black/60"
  onclose={() => { pendingDiscard = null; }}
>
  <h2 id="discard-heading" class="nasa-title text-base">Discard unsaved {discardLabel} changes?</h2>
  <p class="mt-2 text-sm text-[var(--text-secondary)]">Your edits will be lost if you continue.</p>
  <div class="mt-5 flex justify-end gap-3 text-sm">
    <button class="border border-[var(--border-interactive)] px-3 py-1.5" onclick={() => discardDialog.close()}>Keep editing</button>
    <button class="bg-[var(--btn-danger-bg)] px-3 py-1.5 text-[var(--btn-danger-text)]" onclick={() => {
      const proceed = pendingDiscard;
      discardDialog.close();
      proceed?.();
    }}>Discard changes</button>
  </div>
</dialog>

<div inert={savingWorkflow || triggerSaving || launching || changingProject} class="flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-[var(--bg-canvas)]">
  <!-- 44px Mission Control Annunciator Strip -->
  <header class="flex h-11 shrink-0 items-center justify-between border-b border-[var(--border-strong)] bg-[var(--bg-surface)]">
    <div class="flex h-full min-w-0 items-center">
      {#if cockpit.sidebarCollapsed}
        <button
          type="button"
          class="flex h-full items-center justify-center border-r border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Open sidebar (Ctrl+B)"
          aria-label="Open sidebar"
          onclick={() => (cockpit.sidebarCollapsed = false)}
        >
          <Icon name="panel-left" size={15} />
        </button>
        <div class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-3 sm:flex">
          <WormWordmark width={68} class="text-[var(--nasa-red)]" />
        </div>
      {/if}

      <div class="flex min-w-0 items-center gap-2 px-4">
        <span class="mc-label shrink-0 text-[var(--text-muted)]">FLIGHT PLAN</span>
        <span class="mc-mono text-[11px] text-[var(--text-muted)]">·</span>
        <h1 class="nasa-title truncate text-[14.5px] text-[var(--text-primary)]">
          {#if railTab === 'triggers'}
            Triggers
          {:else if definition}
            {definition.title || definition.id}
          {:else}
            Workflows
          {/if}
        </h1>
        {#if railTab === 'workflows' ? dirty : triggerDirty}
          <span class="mc-mono shrink-0 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0 text-[9.5px] font-semibold uppercase text-[var(--accent-amber-badge)]">
            UNSAVED
          </span>
        {/if}
      </div>
    </div>

    <!-- Right control strip -->
    <div class="flex h-full shrink-0 items-stretch">
      {#if railTab === 'workflows' && definition}
        <!-- Schematic | Split | TOML toggle -->
        <div class="hidden h-full items-stretch border-l border-[var(--line)] md:flex">
          {#each ['schematic', 'split', 'toml'] as EditorMode[] as mode (mode)}
            <button
              type="button"
              class="mc-mono border-b-2 px-2.5 text-[10.5px] uppercase tracking-[0.06em] transition-colors {editorMode === mode
                ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'border-b-transparent text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
              onclick={() => switchEditorMode(mode)}
            >
              {mode}
            </button>
          {/each}
        </div>

        <!-- Live validation status lamp -->
        <div class="relative flex h-full items-stretch border-l border-[var(--line)]">
          <button
            type="button"
            class="mc-mono flex h-full items-center gap-1.5 px-3 text-[10.5px] uppercase tracking-[0.05em] transition-colors hover:bg-[var(--bg-hover)] {errorIssues.length > 0
              ? 'text-[var(--accent-red)]'
              : warningIssues.length > 0
                ? 'text-[var(--accent-amber-badge)]'
                : 'text-[var(--accent-green)]'}"
            onclick={() => (showFaultsPopover = !showFaultsPopover)}
            title="Inspect validation status"
          >
            <span
              class="mc-lamp {errorIssues.length > 0
                ? 'bg-[var(--accent-red)]'
                : warningIssues.length > 0
                  ? 'bg-[var(--accent-amber)]'
                  : 'bg-[var(--accent-green)]'}"
            ></span>
            <span>
              {#if validating}
                CHECKING
              {:else if errorIssues.length > 0}
                {errorIssues.length} {errorIssues.length === 1 ? 'FAULT' : 'FAULTS'}
              {:else if warningIssues.length > 0}
                {warningIssues.length} WARN
              {:else}
                NOMINAL
              {/if}
            </span>
          </button>

          {#if showFaultsPopover}
            <div
              class="absolute top-full right-0 z-40 mt-1 w-[360px] max-w-[90vw] rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-2.5"
              style="box-shadow: var(--shadow-popover);"
            >
              <div class="mb-2 flex items-center justify-between border-b border-[var(--line)] pb-1.5">
                <span class="mc-label text-[10px] text-[var(--text-secondary)]">
                  RUST SCHEMA VALIDATION
                </span>
                <button
                  type="button"
                  class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                  onclick={() => (showFaultsPopover = false)}
                >
                  <Icon name="x" size={12} />
                </button>
              </div>
              {#if issues.length === 0}
                <p class="mc-mono py-2 text-[11px] text-[var(--accent-green)]">
                  All structural, artifact, and loop checks passed.
                </p>
              {:else}
                <div class="max-h-[260px] space-y-1.5 overflow-y-auto">
                  {#each issues as iss, i (`pop-${i}`)}
                    <button
                      type="button"
                      class="w-full rounded-[var(--radius-ctrl)] border border-l-2 px-2.5 py-1.5 text-left text-[11.5px] transition-colors hover:bg-[var(--bg-hover)] {iss.severity === 'error'
                        ? 'border-[var(--accent-red-border)] border-l-[var(--accent-red)] bg-[var(--accent-red-soft)]'
                        : 'border-[var(--accent-amber-border)] border-l-[var(--accent-amber)] bg-[var(--accent-amber-soft)]'}"
                      onclick={() => jumpToIssue(iss)}
                    >
                      <div class="mc-mono text-[9.5px] uppercase text-[var(--text-muted)]">
                        {iss.step_id ? `STEP · ${iss.step_id}` : 'WORKFLOW'}{iss.field ? ` · ${iss.field}` : ''}
                      </div>
                      <div class="mt-0.5 text-[var(--text-primary)]">{iss.message}</div>
                    </button>
                  {/each}
                </div>
              {/if}
            </div>
          {/if}
        </div>

        <!-- Run button -->
        <button
          type="button"
          disabled={(!validating && errorIssues.length > 0) || savingWorkflow || loadingWorkflow}
          class="flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[12px] font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Save and launch workflow"
          onclick={handleRunNow}
        >
          <Icon name="zap" size={12} />
          <span>Run</span>
        </button>

        <!-- Save button -->
        <button
          type="button"
          disabled={savingWorkflow || loadingWorkflow || (!validating && errorIssues.length > 0)}
          class="mc-label flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3.5 text-[10.5px] transition-colors {dirty
            ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]'
            : 'text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
          title="Save workflow (Ctrl+S)"
          onclick={saveCurrentWorkflow}
        >
          <Icon name="check" size={12} />
          <span>{savingWorkflow ? 'SAVING…' : 'SAVE'}</span>
        </button>
      {/if}

      <button
        type="button"
        class="flex h-full items-center justify-center border-l border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Back to chat (Esc)"
        aria-label="Close Workflows"
        onclick={() => (cockpit.activeView = 'chat')}
      >
        <Icon name="x" size={15} />
      </button>
    </div>
  </header>

  <!-- Main 3-Pane Body + Right Drawing Title Block -->
  <div class="editor-body flex min-h-0 flex-1 overflow-hidden">
    <!-- Left Inventory Rail -->
    <aside
      class="inventory flex h-full w-[252px] shrink-0 flex-col border-r border-[var(--border-strong)] bg-[var(--bg-sidebar)]"
      aria-label="Workflows and triggers inventory"
    >
      <!-- Workflows | Triggers tabs -->
      <div class="grid shrink-0 grid-cols-2 divide-x divide-[var(--line)] border-b border-[var(--border-strong)] bg-[var(--bg-surface)]">
        <button
          type="button"
          class="mc-label border-b-2 py-2 text-[10px] transition-colors {railTab === 'workflows'
            ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
            : 'border-b-transparent text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
          onclick={showWorkflows}
        >
          WORKFLOWS · {cockpit.workflows.length}
        </button>
        <button
          type="button"
          class="mc-label border-b-2 py-2 text-[10px] transition-colors {railTab === 'triggers'
            ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
            : 'border-b-transparent text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
          onclick={() => {
            railTab = 'triggers';
            void cockpit.refreshTriggers();
            if (!selectedTriggerId && cockpit.triggers.length > 0) {
              void loadTrigger(cockpit.triggers[0].trigger_id);
            }
          }}
        >
          TRIGGERS · {cockpit.triggers.length}
        </button>
      </div>

      {#if railTab === 'workflows'}
        <!-- Toolbar: New + Refresh + Workspace selector -->
        <div class="shrink-0 space-y-2 border-b border-[var(--line)] p-2.5">
          <div class="flex items-center gap-1.5">
            <button
              type="button"
              class="mc-label flex flex-1 items-center justify-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-[10px] text-[var(--text-primary)] hover:border-[var(--border-focus)] hover:bg-[var(--bg-hover)]"
              onclick={() => (creatingWorkflow = !creatingWorkflow)}
            >
              <Icon name="plus" size={11} />
              <span>NEW WORKFLOW</span>
            </button>
            <button
              type="button"
              class="rounded-[var(--radius-ctrl)] border border-[var(--line)] p-1.5 text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              title="Reload workflows from disk"
              aria-label="Reload workflows"
              onclick={refreshInventory}
            >
              <Icon name="refresh" size={12} />
            </button>
          </div>

          {#if cockpit.workspaces.length > 0}
            <select
              aria-label="Workspace workflow filter"
              value={filterWorkspaceId}
              disabled={loadingWorkflow}
              onchange={(e) => {
                const next = e.currentTarget.value;
                e.currentTarget.value = filterWorkspaceId;
                void changeProject(next);
              }}
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[10.5px] text-[var(--text-secondary)] outline-none focus:border-[var(--border-focus)]"
            >
              <option value="">Global workflows only</option>
              {#each cockpit.workspaces as ws (ws.id)}
                <option value={ws.id}>Global + {ws.name}</option>
              {/each}
            </select>
          {/if}

          {#if cockpit.workflows.length && !creatingWorkflow}
            <WorkflowSearch bind:query={workflowQuery} />
          {/if}

          {#if creatingWorkflow}
            <div class="space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2.5">
              <div class="flex items-center justify-between">
                <span class="mc-label text-[9.5px] text-[var(--text-secondary)]">STARTER TEMPLATE</span>
                <button
                  type="button"
                  class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                  onclick={() => (creatingWorkflow = false)}
                >
                  <Icon name="x" size={11} />
                </button>
              </div>
              <input
                type="text"
                bind:value={newWfId}
                placeholder="workflow-id (optional)"
                class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              />
              <div class="grid grid-cols-2 gap-1">
                <button
                  type="button"
                  class="mc-mono rounded-[var(--radius-ctrl)] border py-1 text-[10px] uppercase {newWfScope === 'global'
                    ? 'border-[var(--border-focus)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                    : 'border-[var(--line)] text-[var(--text-muted)]'}"
                  onclick={() => (newWfScope = 'global')}
                >
                  Global
                </button>
                <button
                  type="button"
                  disabled={cockpit.workspaces.length === 0}
                  class="mc-mono rounded-[var(--radius-ctrl)] border py-1 text-[10px] uppercase {newWfScope === 'workspace'
                    ? 'border-[var(--border-focus)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                    : 'border-[var(--line)] text-[var(--text-muted)]'}"
                  onclick={() => (newWfScope = 'workspace')}
                >
                  Workspace
                </button>
              </div>
              <div class="space-y-1">
                {#each WORKFLOW_TEMPLATES as tpl (tpl.key)}
                  <button
                    type="button"
                    class="w-full rounded-[var(--radius-ctrl)] border px-2 py-1.5 text-left transition-colors {newWfTemplateKey === tpl.key
                      ? 'border-[var(--border-focus)] bg-[var(--bg-active)]'
                      : 'border-[var(--line)] bg-[var(--bg-elevated)] hover:border-[var(--border-strong)]'}"
                    onclick={() => (newWfTemplateKey = tpl.key)}
                  >
                    <div class="mc-mono text-[10px] font-semibold text-[var(--text-primary)]">
                      {tpl.label}
                    </div>
                    <div class="mt-0.5 text-[10.5px] leading-snug text-[var(--text-muted)]">
                      {tpl.tagline}
                    </div>
                  </button>
                {/each}
              </div>
              <button
                type="button"
                class="mc-label w-full rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] py-1.5 text-[10px] text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
                onclick={() => startNewWorkflow(newWfTemplateKey, newWfId, newWfScope)}
              >
                CREATE DRAFT
              </button>
            </div>
          {/if}
        </div>

        <!-- Workflow inventory list -->
        <div class="min-h-0 flex-1 overflow-y-auto">
          {#if isNewWorkflow && definition}
            <div class="border-b border-[var(--line)] bg-[var(--bg-active)] px-3 py-2">
              <div class="flex items-center justify-between gap-2">
                <span class="nasa-title truncate text-[12.5px] text-[var(--text-primary)]">
                  {definition.title || 'New Workflow'}
                </span>
                <span class="mc-mono text-[9.5px] uppercase text-[var(--accent-amber-badge)]">
                  DRAFT
                </span>
              </div>
              <div class="mc-mono text-[10px] text-[var(--text-muted)]">{definition.id}</div>
            </div>
          {/if}

          <!-- Global Workflows -->
          <div class="border-b border-[var(--line)] bg-[var(--bg-surface)] px-3 py-1">
            <span class="mc-label text-[9.5px] text-[var(--text-muted)]">
              GLOBAL · {globalWorkflows.length}
            </span>
          </div>
          {#if globalWorkflows.length === 0}
            <div class="px-3 py-3 text-[11.5px] text-[var(--text-muted)]">
              {workflowQuery.trim() ? 'No matching global workflows.' : 'No global workflows yet.'}
            </div>
          {:else}
            <div class="divide-y divide-[var(--line-muted)]">
              {#each globalWorkflows as wf (wfKey(wf))}
                {@const active = isWfSelected(wf)}
                {@const key = wfKey(wf)}
                <div
                  class="group relative border-l-2 transition-colors {active
                    ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                    : 'border-l-transparent hover:bg-[var(--bg-hover)]'}"
                >
                  <button
                    type="button"
                    class="w-full px-3 py-2 text-left"
                    onclick={() => loadWorkflow(wf.id, 'global', null)}
                  >
                    <div class="flex items-center justify-between gap-1.5">
                      <span class="nasa-title truncate text-[12.5px] text-[var(--text-primary)]">
                        {wf.title}
                      </span>
                      <span class="mc-mono shrink-0 text-[10px] text-[var(--text-muted)] group-hover:hidden">
                        {wf.step_count}S·{wf.gate_count}G{wf.has_auto_check ? ' incl. auto' : ''}
                      </span>
                    </div>
                    <div class="mc-mono mt-0.5 truncate text-[10px] text-[var(--text-muted)]">
                      {wf.id}
                    </div>
                  </button>
                  <div class="absolute top-1.5 right-2 hidden items-center gap-0.5 bg-[var(--bg-elevated)] px-1 py-0.5 group-hover:flex">
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      title="Duplicate workflow"
                      onclick={() => duplicateWorkflow(wf)}
                    >
                      <Icon name="copy" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:text-[var(--accent-red)]"
                      title="Delete workflow"
                      onclick={() => (confirmDeleteKey = confirmDeleteKey === key ? null : key)}
                    >
                      <Icon name="trash" size={11} />
                    </button>
                  </div>
                  {#if confirmDeleteKey === key}
                    <div class="flex items-center justify-between gap-1.5 border-t border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-1.5">
                      <span class="mc-mono text-[10px] text-[var(--accent-red)]">Delete file?</span>
                      <div class="flex gap-1">
                        <button
                          type="button"
                          class="mc-mono rounded-[var(--radius-ctrl)] bg-[var(--btn-danger-bg)] px-2 py-0.5 text-[9.5px] uppercase text-[var(--btn-danger-text)]"
                          onclick={() => deleteWorkflow(wf)}
                        >
                          Yes
                        </button>
                        <button
                          type="button"
                          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[9.5px] uppercase text-[var(--text-secondary)]"
                          onclick={() => (confirmDeleteKey = null)}
                        >
                          No
                        </button>
                      </div>
                    </div>
                  {/if}
                </div>
              {/each}
            </div>
          {/if}

          <!-- Workspace-local Workflows -->
          {#if workspaceWorkflows.length > 0}
            <div class="border-t border-b border-[var(--line)] bg-[var(--bg-surface)] px-3 py-1">
              <span class="mc-label text-[9.5px] text-[var(--text-muted)]">
                WORKSPACE · {workspaceWorkflows.length}
              </span>
            </div>
            <div class="divide-y divide-[var(--line-muted)]">
              {#each workspaceWorkflows as wf (wfKey(wf))}
                {@const active = isWfSelected(wf)}
                {@const key = wfKey(wf)}
                <div
                  class="group relative border-l-2 transition-colors {active
                    ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                    : 'border-l-transparent hover:bg-[var(--bg-hover)]'}"
                >
                  <button
                    type="button"
                    class="w-full px-3 py-2 text-left"
                    onclick={() => loadWorkflow(wf.id, 'workspace', wf.workspace_id ?? null)}
                  >
                    <div class="flex items-center justify-between gap-1.5">
                      <span class="nasa-title truncate text-[12.5px] text-[var(--text-primary)]">
                        {wf.title}
                      </span>
                      <span class="mc-mono shrink-0 text-[10px] text-[var(--text-muted)] group-hover:hidden">
                        {wf.step_count}S·{wf.gate_count}G{wf.has_auto_check ? ' incl. auto' : ''}
                      </span>
                    </div>
                    <div class="mc-mono mt-0.5 truncate text-[10px] text-[var(--text-muted)]">
                      {wf.id}
                    </div>
                  </button>
                  <div class="absolute top-1.5 right-2 hidden items-center gap-0.5 bg-[var(--bg-elevated)] px-1 py-0.5 group-hover:flex">
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      title="Duplicate workflow"
                      onclick={() => duplicateWorkflow(wf)}
                    >
                      <Icon name="copy" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:text-[var(--accent-red)]"
                      title="Delete workflow"
                      onclick={() => (confirmDeleteKey = confirmDeleteKey === key ? null : key)}
                    >
                      <Icon name="trash" size={11} />
                    </button>
                  </div>
                  {#if confirmDeleteKey === key}
                    <div class="flex items-center justify-between gap-1.5 border-t border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-3 py-1.5">
                      <span class="mc-mono text-[10px] text-[var(--accent-red)]">Delete file?</span>
                      <div class="flex gap-1">
                        <button
                          type="button"
                          class="mc-mono rounded-[var(--radius-ctrl)] bg-[var(--btn-danger-bg)] px-2 py-0.5 text-[9.5px] uppercase text-[var(--btn-danger-text)]"
                          onclick={() => deleteWorkflow(wf)}
                        >
                          Yes
                        </button>
                        <button
                          type="button"
                          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[9.5px] uppercase text-[var(--text-secondary)]"
                          onclick={() => (confirmDeleteKey = null)}
                        >
                          No
                        </button>
                      </div>
                    </div>
                  {/if}
                </div>
              {/each}
            </div>
          {/if}
        </div>
      {:else}
        <!-- TRIGGERS INVENTORY RAIL (basic v1) -->
        <div class="flex shrink-0 items-center gap-1.5 border-b border-[var(--line)] p-2.5">
          <button
            type="button"
            class="mc-label flex flex-1 items-center justify-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-[10px] text-[var(--text-primary)] hover:border-[var(--border-focus)] hover:bg-[var(--bg-hover)]"
            onclick={() => startNewTrigger()}
          >
            <Icon name="plus" size={11} />
            <span>NEW TRIGGER</span>
          </button>
          <button
            type="button"
            class="rounded-[var(--radius-ctrl)] border border-[var(--line)] p-1.5 text-[var(--text-muted)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            title="Refresh triggers"
            onclick={() => cockpit.refreshTriggers()}
          >
            <Icon name="refresh" size={12} />
          </button>
        </div>

        <div class="min-h-0 flex-1 divide-y divide-[var(--line-muted)] overflow-y-auto">
          {#if cockpit.triggers.length === 0 && !isNewTrigger}
            <div class="px-3 py-4 text-[12px] text-[var(--text-muted)]">
              No triggers configured yet.
            </div>
          {:else}
            {#each cockpit.triggers as trig (trig.trigger_id)}
              {@const active = selectedTriggerId === trig.trigger_id && !isNewTrigger}
              <button
                type="button"
                class="w-full border-l-2 px-3 py-2 text-left transition-colors {active
                  ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                  : 'border-l-transparent hover:bg-[var(--bg-hover)]'}"
                onclick={() => loadTrigger(trig.trigger_id)}
              >
                <div class="flex items-center justify-between gap-2">
                  <span class="flex min-w-0 items-center gap-1.5">
                    <span
                      class="mc-lamp {trig.last_error
                        ? 'bg-[var(--accent-red)]'
                        : trig.enabled
                          ? 'bg-[var(--accent-green)]'
                          : 'bg-[var(--text-muted)]'}"
                    ></span>
                    <span class="nasa-title truncate text-[12.5px] text-[var(--text-primary)]">
                      {trig.title}
                    </span>
                  </span>
                  <span class="mc-mono shrink-0 text-[9.5px] text-[var(--text-muted)]">
                    {trig.every_minutes}M
                  </span>
                </div>
                <div class="mc-mono mt-0.5 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
                  <span class="truncate">{trig.trigger_id}</span>
                  <span>{trig.enabled ? 'ON' : 'OFF'}</span>
                </div>
              </button>
            {/each}
          {/if}
        </div>
      {/if}
    </aside>

    <!-- Center + Right Workspace -->
    {#if railTab === 'triggers'}
      <TriggerEditorPanel
        busy={loadingTrigger}
        onDirty={(value) => (triggerDirty = value)}
        onSaving={(value) => (triggerSaving = value)}
        detail={activeTriggerDetail}
        summary={selectedTriggerSummary}
        isNew={isNewTrigger}
        onSaved={async (saved) => {
          triggerDirty = false;
          activeTriggerDetail = saved;
          selectedTriggerId = saved.trigger_id;
          isNewTrigger = false;
          await cockpit.refreshTriggers();
        }}
        onDeleted={async () => {
          triggerDirty = false;
          await cockpit.refreshTriggers();
          if (cockpit.triggers.length > 0) {
            await loadTrigger(cockpit.triggers[0].trigger_id);
          } else {
            activeTriggerDetail = null;
            selectedTriggerId = null;
            isNewTrigger = false;
          }
        }}
        onJumpToWorkflow={(wfId) => void loadWorkflow(wfId, 'global', null, false, true)}
      />
    {:else if loadingWorkflow}
      <div class="nasa-grid-canvas flex flex-1 items-center justify-center">
        <span class="mc-mono text-[12px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
          LOADING FLIGHT PLAN…
        </span>
      </div>
    {:else if !definition}
      <div class="nasa-grid-canvas flex flex-1 items-center justify-center p-8">
        <div class="max-w-[420px] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-5">
          <p class="mc-label text-[var(--text-muted)]">FIG. 00 — NO WORKFLOW SELECTED</p>
          <div class="mt-4 flex flex-wrap gap-2">
            {#each WORKFLOW_TEMPLATES.slice(0, 2) as tpl (tpl.key)}
              <button
                type="button"
                class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-[10.5px] text-[var(--text-primary)] hover:border-[var(--border-focus)]"
                onclick={() => startNewWorkflow(tpl.key, '', 'global')}
              >
                + {tpl.label}
              </button>
            {/each}
          </div>
        </div>
      </div>
    {:else}
      <!-- Center Canvas (Schematic / Split / Raw TOML) -->
      <div class="flex min-w-0 flex-1 overflow-hidden" class:split-panes={editorMode === 'split'}>
        {#if editorMode === 'schematic' || editorMode === 'split'}
          <div class="contents" inert={visualLocked}>
            <FlightPlanCanvas
              {definition}
              scope={activeScope}
              workspaceName={activeWorkspaceName}
              {selectedStepIdx}
              {issues}
              onSelectWorkflowSettings={() => (selectedStepIdx = null)}
              onSelectStep={(idx) => (selectedStepIdx = idx)}
              onInsertStep={handleInsertStep}
              onDeleteStep={handleDeleteStep}
              onDuplicateStep={handleDuplicateStep}
              onMoveStep={handleMoveStep}
            />
          </div>
        {/if}

        {#if editorMode === 'toml' || editorMode === 'split'}
          <div
            class="source-pane flex min-h-0 min-w-0 flex-1 flex-col bg-[var(--bg-code)] {editorMode === 'split'
              ? 'max-w-[48%] border-l border-[var(--border-strong)]'
              : ''}"
          >
            <div class="flex shrink-0 items-center justify-between border-b border-[var(--line)] bg-[var(--bg-code-header)] px-3.5 py-1.5">
              <span class="mc-label truncate text-[10px] text-[var(--text-secondary)]">
                RAW TOML · {definition.id || 'draft'}.toml
              </span>
              <button
                type="button"
                class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-0.5 text-[9.5px] uppercase text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                title="Format TOML source"
                onclick={() => void runValidation(tomlEditedDirectly ? 'raw_toml' : 'definition', true)}
              >
                Format
              </button>
            </div>
            <textarea
              aria-label="Workflow TOML source"
              spellcheck="false"
              readonly={!tomlEditedDirectly && validating}
              bind:value={rawToml}
              oninput={() => {
                dirty = true;
                tomlEditedDirectly = true;
                scheduleValidation('raw_toml');
              }}
              class="mc-mono min-h-0 flex-1 resize-none bg-transparent p-4 text-[12px] leading-relaxed text-[var(--text-primary)] outline-none"
            ></textarea>
          </div>
        {/if}
      </div>

      <!-- Right Inspector (shown in Schematic and Split modes) -->
      {#if editorMode !== 'toml'}
        <div class="contents" inert={visualLocked}>
          <StepInspector
            {definition}
            scope={activeScope}
            workspaceId={activeWorkspaceId}
            projectId={filterWorkspaceId}
            isNew={isNewWorkflow}
            sourcePath={activeSourcePath}
            {selectedStepIdx}
            {issues}
            onMutateDefinition={mutateDefinition}
            onChangeScope={(nextScope, nextWsId) => {
              activeScope = nextScope;
              activeWorkspaceId = nextWsId;
              dirty = true;
            }}
            onRenameStepId={handleRenameStepId}
          />
        </div>
      {/if}
    {/if}

    <TitleBlockRail
      dwgNo="CKPT-003"
      rev="REV C"
      sheet="SHEET 1 OF 1"
      scale="FLIGHT PLAN"
      serial={definition?.id ?? 'WKF'}
    />
  </div>
</div>

<style>
  .editor-body { container-type: inline-size; }

  @container (max-width: 1320px) {
    .inventory { width: 218px; }
    .editor-body :global(aside[aria-label='Workflow inspector']) { width: 326px; }
  }

  @container (max-width: 1140px) {
    .split-panes { flex-direction: column; }
    .split-panes .source-pane {
      max-width: none;
      border-left: none;
      border-top: 1px solid var(--border-strong);
    }
  }
</style>
