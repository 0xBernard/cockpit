<script lang="ts">
  import { onMount, tick } from 'svelte';
  import CornerTicks from '$lib/components/CornerTicks.svelte';
  import FigurePlate from '$lib/components/FigurePlate.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type {
    WorkflowDefinition,
    WorkflowStepDef,
    WorkflowStepKind,
    WorkflowValidationIssue
  } from '$lib/types/cockpit';
  import {
    getBackwardLoops,
    STEP_KIND_META,
    STEP_KIND_ORDER
  } from './workflowTemplates';

  let {
    definition,
    scope,
    workspaceName = null,
    selectedStepIdx,
    issues = [],
    onSelectWorkflowSettings,
    onSelectStep,
    onInsertStep,
    onDeleteStep,
    onDuplicateStep,
    onMoveStep
  }: {
    definition: WorkflowDefinition;
    scope: 'global' | 'workspace' | string;
    workspaceName?: string | null;
    selectedStepIdx: number | null;
    issues: WorkflowValidationIssue[];
    onSelectWorkflowSettings: () => void;
    onSelectStep: (idx: number) => void;
    onInsertStep: (atIdx: number, kind: WorkflowStepKind) => void;
    onDeleteStep: (idx: number) => void;
    onDuplicateStep: (idx: number) => void;
    onMoveStep: (fromIdx: number, toIdx: number) => void;
  } = $props();

  let hoveredStepIdx = $state<number | null>(null);
  let insertMenuIdx = $state<number | null>(null);
  let draggingIdx = $state<number | null>(null);
  let dragOverIdx = $state<number | null>(null);

  let stackEl = $state<HTMLDivElement | null>(null);
  let stepEls = $state<Array<HTMLDivElement | null>>([]);
  let stepCenters = $state<number[]>([]);
  let stackHeight = $state(0);

  let loops = $derived(getBackwardLoops(definition.steps));
  let maxLane = $derived(loops.reduce((m, l) => Math.max(m, l.lane), -1));
  let railWidth = $derived(loops.length > 0 ? Math.max(82, (maxLane + 1) * 34 + 44) : 0);

  let issuesByStep = $derived.by(() => {
    const map = new Map<string, WorkflowValidationIssue[]>();
    for (const issue of issues) {
      if (!issue.step_id) continue;
      const list = map.get(issue.step_id) ?? [];
      list.push(issue);
      map.set(issue.step_id, list);
    }
    return map;
  });

  let workflowLevelIssues = $derived(issues.filter((i) => !i.step_id));

  function measurePositions() {
    if (!stackEl) return;
    const stackRect = stackEl.getBoundingClientRect();
    stackHeight = stackEl.scrollHeight;
    stepCenters = definition.steps.map((_, idx) => {
      const el = stepEls[idx];
      if (!el) return 0;
      const r = el.getBoundingClientRect();
      return r.top - stackRect.top + r.height / 2;
    });
  }

  onMount(() => {
    const ro = new ResizeObserver(() => measurePositions());
    if (stackEl) ro.observe(stackEl);
    return () => ro.disconnect();
  });

  $effect(() => {
    // Re-measure whenever steps, insert menus, or issues change layout height.
    void definition.steps;
    void insertMenuIdx;
    void issues.length;
    void tick().then(() => measurePositions());
  });

  function stepPad(idx: number): string {
    return String(idx + 1).padStart(2, '0');
  }

  function stepSummaryLine(step: WorkflowStepDef): string {
    switch (step.kind) {
      case 'skill':
        if (step.skill?.trim()) return `skill:${step.skill.trim()}`;
        return step.prompt.trim().split('\n')[0]?.slice(0, 96) || 'No prompt configured';
      case 'gate':
        return step.description?.trim() || (step.items_from ? `Reads ${step.items_from}` : 'Human checkpoint');
      case 'check':
        return step.command.trim() === 'auto' ? 'Auto-detect workspace build/test check' : step.command;
      case 'script':
        return step.command || 'No command configured';
      case 'count':
        return `${step.source_step || '?'}/${step.file || '?'} · ${step.items_field || 'items'} <= ${step.max_count}`;
    }
  }

  function handleDragStart(idx: number, e: DragEvent) {
    draggingIdx = idx;
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', String(idx));
    }
  }

  function handleDragOver(idx: number, e: DragEvent) {
    if (draggingIdx === null || draggingIdx === idx) return;
    e.preventDefault();
    dragOverIdx = idx;
  }

  function handleDrop(idx: number, e: DragEvent) {
    e.preventDefault();
    if (draggingIdx !== null && draggingIdx !== idx) {
      onMoveStep(draggingIdx, idx);
    }
    draggingIdx = null;
    dragOverIdx = null;
  }

  function handleDragEnd() {
    draggingIdx = null;
    dragOverIdx = null;
  }
</script>

<div class="nasa-grid-canvas relative min-h-0 flex-1 overflow-y-auto">
  <CornerTicks inset={10} size={11} />

  <div class="relative z-10 mx-auto max-w-[780px] px-5 py-5">
    <!-- Mission Header Plate (click to edit workflow-level settings) -->
    <button
      type="button"
      class="w-full rounded-[var(--radius-panel)] border text-left transition-colors duration-100 ease-out {selectedStepIdx === null
        ? 'border-[var(--border-focus)] bg-[var(--bg-elevated)]'
        : 'border-[var(--border-strong)] bg-[var(--bg-surface)] hover:border-[var(--border-interactive)]'}"
      onclick={onSelectWorkflowSettings}
    >
      <div class="px-3.5 pt-2.5 pb-3">
        <FigurePlate
          title="FIG. 01 — FLIGHT PLAN"
          meta="{scope === 'workspace' ? `WS · ${workspaceName ?? 'LOCAL'}` : 'GLOBAL'} · {definition.steps.length} STEPS"
        >
          {#snippet right()}
            <span class="mc-mono text-[10px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
              {selectedStepIdx === null ? 'CONFIG ACTIVE' : 'SETTINGS'}
            </span>
          {/snippet}
        </FigurePlate>

        <div class="mt-2.5 flex items-start justify-between gap-3">
          <div class="min-w-0">
            <div class="flex flex-wrap items-center gap-2">
              <h2 class="nasa-title text-[16px] text-[var(--text-primary)]">
                {definition.title.trim() || 'Untitled Workflow'}
              </h2>
              <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-code)] px-1.5 py-0 text-[10.5px] text-[var(--text-secondary)]">
                {definition.id || 'unnamed'}
              </span>
            </div>
            {#if definition.description.trim()}
              <p class="mt-1 line-clamp-2 text-[12px] leading-snug text-[var(--text-secondary)]">
                {definition.description}
              </p>
            {/if}
          </div>

          {#if workflowLevelIssues.some((i) => i.severity === 'error')}
            <span class="mc-label shrink-0 rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-1.5 py-0.5 text-[9.5px] text-[var(--accent-red)]">
              CONFIG FAULT
            </span>
          {/if}
        </div>

        <div class="mt-2.5 flex flex-wrap items-center gap-1.5">
          <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-muted)]">
            {scope === 'workspace' ? 'WORKSPACE' : 'GLOBAL'}
          </span>
          {#if definition.worktree?.enabled}
            <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--accent-paper)]">
              WORKTREE · {definition.worktree.base_ref || 'HEAD'}
            </span>
          {/if}
          {#if definition.trigger}
            <span
              class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0.5 text-[10px] uppercase {definition.trigger.enabled
                ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                : 'border-[var(--line)] text-[var(--text-muted)]'}"
            >
              TRIGGER · {definition.trigger.enabled ? `EVERY ${definition.trigger.every_minutes}M` : 'PAUSED'}
            </span>
          {/if}
          {#if definition.on_failure?.command?.trim()}
            <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--accent-amber-badge)]">
              ON FAILURE HOOK
            </span>
          {/if}
        </div>
      </div>
    </button>

    <!-- Start bus connector -->
    <div class="flex items-center gap-2 py-2 pl-5">
      <span class="mc-lamp bg-[var(--accent-green)]"></span>
      <span class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
        START · RUN.JSON / TRIGGER.JSON / USER GOAL
      </span>
    </div>

    <!-- Schematic sequence + SVG loop-back rail -->
    <div class="relative flex items-start" bind:this={stackEl}>
      <!-- Left/Main Step Cards Column -->
      <div class="min-w-0 flex-1">
        {#if definition.steps.length === 0}
          <div class="rounded-[var(--radius-panel)] border border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)] px-4 py-8 text-center">
            <p class="mc-label text-[var(--text-muted)]">FIG. 00 — EMPTY SEQUENCE</p>
            <p class="mt-1.5 text-[12.5px] text-[var(--text-secondary)]">
              Insert a step below to begin drafting this workflow.
            </p>
          </div>
        {:else}
          {#each definition.steps as step, idx (`${idx}-${step.kind}`)}
            {@const meta = STEP_KIND_META[step.kind]}
            {@const isSelected = selectedStepIdx === idx}
            {@const stepIssues = issuesByStep.get(step.id) ?? []}
            {@const hasErr = stepIssues.some((i) => i.severity === 'error')}
            {@const hasWarn = !hasErr && stepIssues.length > 0}
            {@const isLoopHighlighted =
              hoveredStepIdx !== null &&
              loops.some(
                (l) =>
                  (l.fromIdx === hoveredStepIdx || l.toIdx === hoveredStepIdx) &&
                  (l.fromIdx === idx || l.toIdx === idx)
              )}

            <!-- Connector + subtle insert trigger between steps -->
            {#if idx > 0}
              <div class="group/wire relative flex h-6 items-center pl-6">
                <div class="h-full w-px bg-[var(--border-strong)]"></div>
                <button
                  type="button"
                  class="mc-mono ml-3 flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-canvas)] px-2 py-1 text-[10px] uppercase tracking-[0.06em] text-[var(--text-secondary)] opacity-60 transition-opacity duration-100 hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] group-hover/wire:opacity-100 focus-visible:opacity-100 {insertMenuIdx === idx ? '!opacity-100 border-[var(--border-focus)] text-[var(--text-primary)]' : ''}"
                  onclick={() => (insertMenuIdx = insertMenuIdx === idx ? null : idx)}
                >
                  <Icon name="plus" size={10} />
                  <span>Insert</span>
                </button>
              </div>
              {#if insertMenuIdx === idx}
                <div class="mb-2 ml-4 flex flex-wrap items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-2">
                  <span class="mc-label mr-1 text-[9.5px] text-[var(--text-muted)]">INSERT BEFORE {stepPad(idx)}</span>
                  {#each STEP_KIND_ORDER as k (k)}
                    {@const km = STEP_KIND_META[k]}
                    <button
                      type="button"
                      class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[10.5px] uppercase text-[var(--text-primary)] hover:border-[var(--border-focus)] hover:bg-[var(--bg-hover)]"
                      onclick={() => {
                        onInsertStep(idx, k);
                        insertMenuIdx = null;
                      }}
                    >
                      <Icon name={km.icon} size={11} />
                      <span>{km.code}</span>
                    </button>
                  {/each}
                  <button
                    type="button"
                    class="ml-auto p-1 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    aria-label="Close insert bar"
                    onclick={() => (insertMenuIdx = null)}
                  >
                    <Icon name="x" size={12} />
                  </button>
                </div>
              {/if}
            {/if}

            <!-- Step Plate -->
            <div
              bind:this={stepEls[idx]}
              role="button"
              tabindex="0"
              draggable="true"
              ondragstart={(e) => handleDragStart(idx, e)}
              ondragover={(e) => handleDragOver(idx, e)}
              ondrop={(e) => handleDrop(idx, e)}
              ondragend={handleDragEnd}
              onmouseenter={() => (hoveredStepIdx = idx)}
              onmouseleave={() => {
                if (hoveredStepIdx === idx) hoveredStepIdx = null;
              }}
              onclick={() => onSelectStep(idx)}
              onkeydown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  onSelectStep(idx);
                } else if (e.altKey && e.key === 'ArrowUp' && idx > 0) {
                  e.preventDefault();
                  onMoveStep(idx, idx - 1);
                } else if (e.altKey && e.key === 'ArrowDown' && idx < definition.steps.length - 1) {
                  e.preventDefault();
                  onMoveStep(idx, idx + 1);
                }
              }}
              class="group relative rounded-[var(--radius-panel)] border border-l-[3px] px-3.5 py-2.5 transition-colors duration-100 ease-out {meta.railClass} {isSelected
                ? 'border-[var(--border-focus)] bg-[var(--bg-elevated)]'
                : hasErr
                  ? 'border-[var(--accent-red-border)] bg-[var(--bg-surface)] hover:bg-[var(--bg-elevated)]'
                  : isLoopHighlighted
                    ? 'border-[var(--accent-amber-border)] bg-[var(--bg-elevated)]'
                    : 'border-[var(--border-strong)] bg-[var(--bg-surface)] hover:border-[var(--border-interactive)]'} {dragOverIdx === idx ? 'ring-1 ring-[var(--border-focus)]' : ''} {draggingIdx === idx ? 'opacity-50' : ''}"
            >
              <!-- Top row: number, kind, title, id, actions -->
              <div class="flex flex-wrap items-start justify-between gap-2">
                <div class="flex min-w-0 flex-wrap items-center gap-2">
                  <span class="mc-mono text-[11px] font-semibold text-[var(--text-muted)]">
                    {stepPad(idx)}
                  </span>
                  <span
                    class="mc-mono inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[9.5px] font-semibold uppercase tracking-[0.06em] {meta.badgeClass}"
                  >
                    <Icon name={meta.icon} size={10} />
                    <span>{meta.code}</span>
                  </span>
                  <span class="nasa-title truncate text-[13.5px] text-[var(--text-primary)]">
                    {step.title.trim() || 'Untitled Step'}
                  </span>
                  <span class="mc-mono text-[10.5px] text-[var(--text-muted)]">
                    {step.id || '(no-id)'}
                  </span>
                </div>

                <!-- Quick step controls -->
                <div class="flex shrink-0 items-center gap-0.5">
                  {#if hasErr}
                    <span
                      class="mc-mono mr-1 inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-1.5 py-0 text-[9.5px] font-semibold text-[var(--accent-red)]"
                      title={stepIssues.map((i) => i.message).join('\n')}
                    >
                      <Icon name="alert" size={10} />
                      <span>{stepIssues.filter((i) => i.severity === 'error').length}</span>
                    </span>
                  {:else if hasWarn}
                    <span
                      class="mc-mono mr-1 inline-flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0 text-[9.5px] font-semibold text-[var(--accent-amber-badge)]"
                      title={stepIssues.map((i) => i.message).join('\n')}
                    >
                      <Icon name="alert" size={10} />
                      <span>WARN</span>
                    </span>
                  {/if}

                  <div class="flex items-center gap-0.5 opacity-0 transition-opacity duration-100 group-hover:opacity-100 group-focus-within:opacity-100 {isSelected ? '!opacity-100' : ''}">
                    <button
                      type="button"
                      disabled={idx === 0}
                      class="rounded-[var(--radius-ctrl)] min-h-6 min-w-6 p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-25"
                      title="Move up (Alt+Up)"
                      aria-label="Move step up"
                      onclick={(e) => {
                        e.stopPropagation();
                        onMoveStep(idx, idx - 1);
                      }}
                    >
                      <Icon name="arrow-down" size={11} class="rotate-180" />
                    </button>
                    <button
                      type="button"
                      disabled={idx === definition.steps.length - 1}
                      class="rounded-[var(--radius-ctrl)] min-h-6 min-w-6 p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-25"
                      title="Move down (Alt+Down)"
                      aria-label="Move step down"
                      onclick={(e) => {
                        e.stopPropagation();
                        onMoveStep(idx, idx + 1);
                      }}
                    >
                      <Icon name="arrow-down" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] min-h-6 min-w-6 p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      title="Duplicate step"
                      aria-label="Duplicate step"
                      onclick={(e) => {
                        e.stopPropagation();
                        onDuplicateStep(idx);
                      }}
                    >
                      <Icon name="copy" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] min-h-6 min-w-6 p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--accent-red)]"
                      title="Delete step"
                      aria-label="Delete step"
                      onclick={(e) => {
                        e.stopPropagation();
                        onDeleteStep(idx);
                      }}
                    >
                      <Icon name="trash" size={11} />
                    </button>
                  </div>
                </div>
              </div>

              <!-- Summary line -->
              <p class="mt-1 truncate text-[12px] text-[var(--text-secondary)]">
                {stepSummaryLine(step)}
              </p>

              <!-- Telemetry chip strip -->
              <div class="mt-2 flex flex-wrap items-center gap-1.5">
                {#if step.kind === 'skill'}
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[9.5px] uppercase {step.sandbox === 'workspace_write'
                      ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
                      : 'border-[var(--line)] text-[var(--text-muted)]'}"
                  >
                    {step.sandbox === 'workspace_write' ? 'RW' : 'RO'}
                  </span>
                  {#if step.fresh_context}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-secondary)]">
                      FRESH
                    </span>
                  {/if}
                  {#if step.include_diff}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-secondary)]">
                      DIFF
                    </span>
                  {/if}
                  {#if step.captures_plan}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-secondary)]">
                      PLAN
                    </span>
                  {/if}
                  {#if step.verify?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--accent-green)]">
                      VERIFY: {step.verify}
                    </span>
                  {/if}
                  {#if step.network}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--accent-amber-badge)]">
                      NET
                    </span>
                  {/if}
                  {#if step.side_effecting}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--accent-red)]">
                      SIDE-EFFECT
                    </span>
                  {/if}
                  {#if step.provider?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-code)] px-1.5 py-0 text-[9.5px] text-[var(--text-secondary)]">
                      {step.provider}{step.model?.trim() ? `/${step.model}` : ''}
                    </span>
                  {/if}
                  {#if step.inputs.length > 0}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)]">
                      IN · {step.inputs.length}
                    </span>
                  {/if}
                  {#if step.output?.file?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-1.5 py-0 text-[9.5px] text-[var(--accent-paper)]">
                      OUT → {step.output.file} ({step.output.schema})
                    </span>
                  {/if}
                {:else if step.kind === 'gate'}
                  <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--accent-amber-badge)]">
                    {step.form}
                  </span>
                  {#if step.items_from?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-secondary)]">
                      FROM {step.items_from}
                    </span>
                  {/if}
                  {#if step.choices.length > 0}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)]">
                      [{step.choices.join(' · ')}]
                    </span>
                  {/if}
                  {#if step.revise_to?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] px-1.5 py-0 text-[9.5px] text-[var(--accent-amber-badge)]">
                      ↺ {step.revise_to}
                    </span>
                  {/if}
                  {#if step.skip_when}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)]">
                      SKIP IF {step.skip_when.field}
                    </span>
                  {/if}
                {:else if step.kind === 'check'}
                  <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-green-border)] px-1.5 py-0 text-[9.5px] text-[var(--accent-green)]">
                    ↺ FIX: {step.fix_step || '(unset)'} ×{step.max_auto_fix_attempts}
                  </span>
                  {#if step.skipped}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-muted)]">
                      SKIPPED
                    </span>
                  {/if}
                {:else if step.kind === 'script'}
                  {#if step.side_effecting}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--accent-red)]">
                      SIDE-EFFECT
                    </span>
                  {/if}
                  {#if step.output?.file?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-1.5 py-0 text-[9.5px] text-[var(--accent-paper)]">
                      OUT → {step.output.file} ({step.output.schema})
                    </span>
                  {/if}
                  {#if step.capture_stdout_as?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-secondary)]">
                      STDOUT → {step.capture_stdout_as}
                    </span>
                  {/if}
                  {#if step.revise_to?.trim()}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] px-1.5 py-0 text-[9.5px] text-[var(--accent-amber-badge)]">
                      ↺ {step.revise_to}
                    </span>
                  {/if}
                {:else if step.kind === 'count'}
                  <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-secondary)]">
                    MAX ≤ {step.max_count}
                  </span>
                  {#if step.filter?.field}
                    <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0 text-[9.5px] text-[var(--text-muted)]">
                      FILTER: {step.filter.field}
                    </span>
                  {/if}
                  <span class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-green-border)] px-1.5 py-0 text-[9.5px] text-[var(--accent-green)]">
                    ↺ FIX: {step.fix_step || '(unset)'} ×{step.max_auto_fix_attempts}
                  </span>
                {/if}
              </div>
            </div>
          {/each}
        {/if}
      </div>

      <!-- SVG Backward Loop-Back Rail -->
      {#if loops.length > 0 && stackHeight > 0}
        <svg
          class="shrink-0 overflow-visible select-none"
          width={railWidth}
          height={stackHeight}
          viewBox="0 0 {railWidth} {stackHeight}"
          aria-label="Workflow backward loop schematic"
        >
          {#each loops as loop (loop.id)}
            {@const yFrom = stepCenters[loop.fromIdx] ?? 0}
            {@const yTo = stepCenters[loop.toIdx] ?? 0}
            {@const xRail = 18 + loop.lane * 34}
            {@const active =
              selectedStepIdx === loop.fromIdx ||
              selectedStepIdx === loop.toIdx ||
              hoveredStepIdx === loop.fromIdx ||
              hoveredStepIdx === loop.toIdx}
            {@const strokeColor =
              loop.kind === 'revise' ? 'var(--accent-amber)' : 'var(--accent-green)'}
            {#if yFrom > 0 && yTo > 0 && yFrom > yTo}
              <g opacity={active ? 1 : 0.62}>
                <path
                  d="M 0 {yFrom} H {xRail} V {yTo} H 6"
                  fill="none"
                  stroke={strokeColor}
                  stroke-width={active ? 1.8 : 1.2}
                  stroke-dasharray={loop.kind === 'revise' ? '4 2.5' : undefined}
                />
                <!-- Arrowhead pointing back into target step -->
                <polygon
                  points="1,{yTo} 8,{yTo - 3.5} 8,{yTo + 3.5}"
                  fill={strokeColor}
                />
                <!-- Source tap dot -->
                <circle cx="0" cy={yFrom} r="2.5" fill={strokeColor} />
                <!-- Vertical rotated lane label -->
                <text
                  x={xRail + 11}
                  y={(yFrom + yTo) / 2}
                  text-anchor="middle"
                  fill={strokeColor}
                  font-family="var(--font-mono)"
                  font-size="8.5"
                  font-weight="600"
                  letter-spacing="0.06em"
                  transform="rotate(90, {xRail + 11}, {(yFrom + yTo) / 2})"
                >
                  {loop.label}
                </text>
              </g>
            {/if}
          {/each}
        </svg>
      {/if}
    </div>

    <!-- Append Step Bar -->
    <div class="mt-3 flex items-center pl-6">
      <div class="h-4 w-px bg-[var(--border-strong)]"></div>
    </div>
    <div class="rounded-[var(--radius-panel)] border border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2.5">
      <div class="flex flex-wrap items-center gap-1.5">
        <span class="mc-label mr-1 text-[10px] text-[var(--text-muted)]">APPEND STEP</span>
        {#each STEP_KIND_ORDER as k (k)}
          {@const km = STEP_KIND_META[k]}
          <button
            type="button"
            class="mc-mono flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[10.5px] uppercase text-[var(--text-primary)] transition-colors duration-100 hover:border-[var(--border-focus)] hover:bg-[var(--bg-hover)]"
            title={km.summary}
            onclick={() => onInsertStep(definition.steps.length, k)}
          >
            <Icon name={km.icon} size={11} />
            <span>+ {km.code}</span>
          </button>
        {/each}
      </div>
    </div>

    <!-- Terminal / On-Failure footer -->
    <div class="mt-3 flex flex-wrap items-center justify-between gap-2 pl-5">
      <div class="flex items-center gap-2">
        <span class="mc-lamp bg-[var(--accent-paper)]"></span>
        <span class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
          END OF SEQUENCE
        </span>
      </div>
      {#if definition.on_failure?.command?.trim()}
        <button
          type="button"
          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2 py-0.5 text-[10px] text-[var(--accent-amber-badge)] hover:border-[var(--border-focus)]"
          onclick={onSelectWorkflowSettings}
        >
          ON FAILURE → {definition.on_failure.command}
        </button>
      {/if}
    </div>
  </div>
</div>
