<script lang="ts">
  import type { WorkflowStepSummary } from '$lib/types/cockpit';
  import Icon from '../Icon.svelte';

  let { steps }: { steps: WorkflowStepSummary[] } = $props();
  let writes = $derived(steps.some((step) => step.sandbox === 'workspace_write'));
  let network = $derived(steps.some((step) => step.network));
  let commands = $derived(steps.filter((step) =>
    !step.skipped && (step.kind === 'check' || step.kind === 'script')).length);
  let summary = $derived([
    writes && 'Workspace write', network && 'Network',
    commands > 0 && `${commands} ${commands === 1 ? 'command' : 'commands'}`
  ].filter(Boolean).join(' · '));
</script>

<details
  class="group rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)]"
  ontoggle={(event) => {
    if (event.currentTarget.open) event.currentTarget.scrollIntoView({ block: 'nearest' });
  }}
>
  <summary class="flex cursor-pointer flex-wrap items-center gap-x-2 gap-y-1 px-2.5 py-1.5 text-[12px] hover:bg-[var(--bg-hover)]">
    <span class="flex items-center gap-1 font-medium">
      <Icon name="chevron-right" size={12} class="group-open:rotate-90" />
      Review {steps.length} {steps.length === 1 ? 'step' : 'steps'}
    </span>
    <span class="ml-auto text-[11.5px] text-[var(--text-secondary)]">{summary}</span>
  </summary>
  <ol class="text-[12px]">
    {#each steps as step, index (step.id)}
      <li class="flex gap-2 border-t border-[var(--line-muted)] px-2.5 py-2">
        <span class="mc-mono text-[var(--text-muted)]">{String(index + 1).padStart(2, '0')}</span>
        <div class="min-w-0 flex-1 [overflow-wrap:anywhere]">
          <div class="flex items-start justify-between gap-2">
            <strong class="font-medium">{step.title || step.id}</strong>
            <span class="mc-label text-[10px] text-[var(--text-muted)]">
              {step.skipped ? 'Skipped' : step.kind}
            </span>
          </div>
          {#if step.kind === 'skill'}
            <p class="text-[var(--text-secondary)]">
              {[step.skill, step.sandbox === 'workspace_write' ? 'Workspace write' :
                step.sandbox === 'read_only' ? 'Read only' : '', step.network && 'Network'].filter(Boolean).join(' · ')}
            </p>
          {:else if step.default_command && !step.skipped}
            {#if step.kind === 'check' && step.default_command.trim() === 'auto'}
              <p class="text-[var(--text-secondary)]">Detect the project’s test command at launch</p>
            {:else}
              <code class="whitespace-pre-wrap text-[var(--text-secondary)]">{step.default_command}</code>
            {/if}
          {/if}
        </div>
      </li>
    {/each}
  </ol>
  {#if steps.some((step) => step.sandbox)}
    <p class="border-t border-[var(--line-muted)] px-2.5 py-2 text-[11px] text-[var(--text-muted)]">
      Skill permissions are requests. Enforcement depends on the provider.
    </p>
  {/if}
</details>
