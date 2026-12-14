<script lang="ts">
  import Icon from '../Icon.svelte';

  let { query = $bindable() }: { query: string } = $props();
</script>

<div class="flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 focus-within:border-[var(--border-focus)]">
  <Icon name="search" size={13} class="text-[var(--text-muted)]" />
  <input
    type="search"
    bind:value={query}
    placeholder="Find a workflow or step"
    aria-label="Filter workflows by name, ID, description, step or skill"
    class="min-w-0 flex-1 bg-transparent py-1.5 text-[12px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
    onkeydown={(event) => {
      if (event.key === 'Escape' && query) {
        event.stopPropagation();
        query = '';
      }
    }}
  />
</div>
