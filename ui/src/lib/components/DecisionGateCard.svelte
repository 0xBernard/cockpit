<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { WorkflowRun, WorkflowStepRun } from '$lib/types/cockpit';
  import Icon from './Icon.svelte';

  let {
    run,
    gate
  }: {
    run: WorkflowRun;
    gate: WorkflowStepRun;
  } = $props();

  let revising = $state(false);
  let note = $state('');
  let showFullCheckOutput = $state(false);
  let noteInputEl = $state<HTMLTextAreaElement | null>(null);

  let busy = $derived(cockpit.submittingGateRunId === run.id);

  let totalSteps = $derived.by(() => {
    try {
      const parsed = JSON.parse(run.definition_json) as { steps?: unknown[] };
      return parsed.steps?.length ?? 0;
    } catch {
      return 0;
    }
  });

  let gateDescription = $derived.by(() => {
    if (gate.is_escalation) {
      return 'Automatic fix retry did not make the verification check pass. Review the command output below and either send revision guidance or abort.';
    }
    try {
      const parsed = JSON.parse(run.definition_json) as {
        steps?: Array<{ id?: string; description?: string }>;
      };
      return (
        parsed.steps?.find((s) => s.id === gate.step_id)?.description ??
        'Human approval required before advancing to the next step.'
      );
    } catch {
      return 'Human approval required before advancing to the next step.';
    }
  });

  let latestCheckStep = $derived.by(() => {
    if (gate.is_escalation) return gate;
    for (let i = run.steps.length - 1; i >= 0; i--) {
      const s = run.steps[i];
      if (s.step_kind === 'check' && (s.status === 'completed' || s.status === 'failed')) {
        return s;
      }
    }
    return null;
  });

  function beginRevise() {
    revising = true;
    queueMicrotask(() => noteInputEl?.focus());
  }

  function handleApprove() {
    if (busy) return;
    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, {
      action: 'approve',
      note: note.trim() ? note.trim() : null
    });
  }

  function handleSubmitRevise() {
    if (busy || !note.trim()) return;
    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, {
      action: 'revise',
      note: note.trim()
    });
  }

  function handleAbort() {
    if (busy) return;
    void cockpit.decideWorkflowGate(run.id, gate.id, gate.gate_revision ?? 1, {
      action: 'abort',
      note: note.trim() ? note.trim() : null
    });
  }

  function handleCardKeydown(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      if (revising) {
        handleSubmitRevise();
      } else {
        handleApprove();
      }
    } else if (e.key === 'Escape' && revising) {
      e.stopPropagation();
      revising = false;
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<article
  class="my-4 rounded-2xl border p-4 shadow-sm transition {gate.is_escalation
    ? 'border-[var(--accent-red)]/45 bg-[var(--bg-elevated)]'
    : 'border-[var(--accent-amber)]/45 bg-[var(--bg-elevated)]'}"
  aria-label="Decision gate: {gate.step_title}"
  onkeydown={handleCardKeydown}
>
  <div class="flex flex-wrap items-start justify-between gap-2">
    <div class="flex items-start gap-2.5">
      <span
        class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border {gate.is_escalation
          ? 'border-[var(--accent-red)]/40 bg-[var(--accent-red)]/10 text-[var(--accent-red)]'
          : 'border-[var(--accent-amber)]/40 bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'}"
      >
        <Icon name={gate.is_escalation ? 'alert' : 'shield'} size={15} />
      </span>

      <div>
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="text-sm font-semibold text-[var(--text-primary)]">
            {gate.step_title}
          </h3>
          <span
            class="rounded-full border px-2 py-0.5 text-[0.65rem] font-semibold uppercase tracking-wide {gate.is_escalation
              ? 'border-[var(--accent-red)]/40 text-[var(--accent-red)]'
              : 'border-[var(--accent-amber)]/40 bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'}"
          >
            {gate.is_escalation ? 'Escalation Gate' : 'Human Gate'}
          </span>
          {#if totalSteps > 0}
            <span class="font-mono-code text-[0.68rem] text-[var(--text-muted)]">
              {run.workflow_title} · Step {gate.step_idx + 1}/{totalSteps}
            </span>
          {/if}
        </div>
        <p class="mt-1 text-xs leading-relaxed text-[var(--text-secondary)]">
          {gateDescription}
        </p>
      </div>
    </div>
  </div>

  {#if latestCheckStep && latestCheckStep.check_command}
    <div
      class="mt-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 text-xs"
    >
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <Icon
            name={latestCheckStep.check_exit_code === 0 ? 'check' : 'terminal'}
            size={13}
            class={latestCheckStep.check_exit_code === 0
              ? 'text-[var(--accent-green)]'
              : 'text-[var(--accent-red)]'}
          />
          <span class="font-mono-code text-[0.72rem] text-[var(--text-primary)]">
            {latestCheckStep.check_command}
          </span>
          <span
            class="font-mono-code rounded px-1.5 py-0.5 text-[0.65rem] font-semibold {latestCheckStep.check_exit_code ===
            0
              ? 'bg-[var(--accent-green)]/15 text-[var(--accent-green)]'
              : 'bg-[var(--accent-red)]/15 text-[var(--accent-red)]'}"
          >
            exit {latestCheckStep.check_exit_code ?? 'timeout'}
          </span>
        </div>

        {#if latestCheckStep.check_output}
          <button
            type="button"
            class="text-[0.68rem] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
            onclick={() => (showFullCheckOutput = !showFullCheckOutput)}
          >
            {showFullCheckOutput ? 'Collapse output' : 'Expand output'}
          </button>
        {/if}
      </div>

      {#if latestCheckStep.check_output && (gate.is_escalation || showFullCheckOutput)}
        <pre
          class="font-mono-code mt-2 overflow-x-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5 text-[0.68rem] leading-relaxed text-[var(--text-secondary)] {showFullCheckOutput
            ? 'max-h-[340px]'
            : 'max-h-[140px]'} overflow-y-auto">{latestCheckStep.check_output}</pre>
      {/if}
    </div>
  {/if}

  {#if revising}
    <div class="mt-3 space-y-2">
      <label
        for="gate-revise-note-{gate.id}"
        class="block text-[0.7rem] font-medium text-[var(--text-secondary)]"
      >
        Revision instructions{gate.revise_to_step_id ? ` (returns to "${gate.revise_to_step_id}")` : ''}
      </label>
      <textarea
        id="gate-revise-note-{gate.id}"
        bind:this={noteInputEl}
        bind:value={note}
        rows="3"
        placeholder="Describe what to change before continuing…"
        class="w-full rounded-xl border border-[var(--border-focus)] bg-[var(--bg-input)] px-3 py-2 text-xs leading-relaxed text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
      ></textarea>
      <div class="flex flex-wrap items-center justify-between gap-2">
        <span class="text-[0.66rem] text-[var(--text-muted)]">
          Ctrl/Cmd + Enter to send revision · Esc to cancel
        </span>
        <div class="flex items-center gap-2">
          <button
            type="button"
            class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            disabled={busy}
            onclick={() => (revising = false)}
          >
            Back
          </button>
          <button
            type="button"
            class="flex items-center gap-1.5 rounded-lg bg-[var(--accent-blue)] px-3.5 py-1.5 text-xs font-semibold text-white transition hover:opacity-90 disabled:opacity-50"
            disabled={busy || !note.trim()}
            onclick={handleSubmitRevise}
          >
            <Icon name="refresh" size={12} />
            <span>Revise{gate.revise_to_step_id ? ` (${gate.revise_to_step_id})` : ''}</span>
          </button>
        </div>
      </div>
    </div>
  {:else}
    <div class="mt-3.5 flex flex-wrap items-center justify-between gap-2">
      <span class="text-[0.68rem] text-[var(--text-muted)]">
        Never auto-approves · survives app restart
      </span>

      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class="flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--accent-red)] transition hover:border-[var(--accent-red)]/40 hover:bg-[var(--accent-red)]/10 disabled:opacity-50"
          disabled={busy}
          onclick={handleAbort}
        >
          <Icon name="x" size={13} />
          <span>Abort</span>
        </button>

        <button
          type="button"
          class="flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] transition hover:bg-[var(--bg-hover)] disabled:opacity-50"
          disabled={busy}
          onclick={beginRevise}
        >
          <Icon name="edit" size={12} />
          <span>Revise with note…</span>
        </button>

        <button
          type="button"
          class="flex items-center gap-1.5 rounded-lg bg-[var(--accent-green)] px-3.5 py-1.5 text-xs font-semibold text-white transition hover:opacity-90 disabled:opacity-50"
          disabled={busy}
          onclick={handleApprove}
        >
          <Icon name="check" size={13} />
          <span>{gate.is_escalation ? 'Continue Anyway' : 'Approve & Continue'}</span>
        </button>
      </div>
    </div>
  {/if}
</article>
