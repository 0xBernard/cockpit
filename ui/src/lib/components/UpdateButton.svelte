<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { updates } from '$lib/stores/updates.svelte';
  import Icon from './Icon.svelte';
</script>

{#if updates.available}
  <button
    type="button"
    aria-haspopup="dialog"
    title="Review Cockpit {updates.available} in Settings"
    class="flex w-full shrink-0 items-center justify-between gap-3 border-l-2 border-[var(--accent-green)] bg-[var(--accent-green-soft)] px-3 py-2 text-[var(--accent-green)] transition-colors hover:bg-[var(--bg-hover)] focus-visible:outline-2 focus-visible:-outline-offset-2"
    onclick={() => {
      cockpit.usagePopoverOpen = false;
      cockpit.settingsOpen = true;
    }}
  >
    <span class="ui-label flex items-center gap-2">
      <Icon name="download" size={14} />
      Update available
    </span>
    <span class="mc-mono text-[11px]">v{updates.available}</span>
  </button>
{/if}
