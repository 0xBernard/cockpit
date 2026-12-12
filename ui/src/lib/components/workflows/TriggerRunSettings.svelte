<script lang="ts">
  import type { TriggerDef } from '$lib/types/cockpit';

  let { trigger, update }: {
    trigger: TriggerDef;
    update: (patch: Partial<TriggerDef>) => void;
  } = $props();

  const field = 'mc-mono mt-1 block w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1.5 text-[12px] text-[var(--text-primary)]';
</script>

<div class="space-y-3 border-t border-[var(--line)] pt-3 text-[12px] text-[var(--text-secondary)]">
  <div class="grid grid-cols-2 gap-3">
    <label>
      Max runs per window
      <input type="number" min="1" placeholder="Unlimited" class={field}
        value={trigger.max_runs_per_window ?? ''}
        oninput={(e) => update({ max_runs_per_window: e.currentTarget.value ? e.currentTarget.valueAsNumber : null })} />
    </label>
    <label>
      Window (hours)
      <input type="number" min="1" required class={field} value={trigger.window_hours}
        oninput={(e) => update({ window_hours: e.currentTarget.valueAsNumber || 0 })} />
    </label>
  </div>
  <p class="text-[11px] text-[var(--text-muted)]">Leave max runs blank for no window limit.</p>
  <label class="flex items-center gap-2">
    <input type="checkbox" checked={trigger.lock_provider ?? false}
      onchange={(e) => update({ lock_provider: e.currentTarget.checked })} />
    Lock all skills to the run’s provider
  </label>
  <label class="flex items-center gap-2">
    <input type="checkbox" checked={Boolean(trigger.on_start_failure)}
      onchange={(e) => update({ on_start_failure: e.currentTarget.checked ? { command: '', timeout_secs: 30 } : null })} />
    Run a command if the workflow fails to start
  </label>
  {#if trigger.on_start_failure}
    <label class="block">
      Start failure command
      <textarea required rows="2" class={field} value={trigger.on_start_failure.command}
        oninput={(e) => update({ on_start_failure: { ...trigger.on_start_failure!, command: e.currentTarget.value } })}></textarea>
    </label>
    <label class="block">
      Command timeout (seconds)
      <input type="number" required min="1" class={field} value={trigger.on_start_failure.timeout_secs}
        oninput={(e) => update({ on_start_failure: { ...trigger.on_start_failure!, timeout_secs: e.currentTarget.valueAsNumber || 0 } })} />
    </label>
  {/if}
</div>
