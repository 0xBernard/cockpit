<script lang="ts">
  import type { Snippet } from 'svelte';

  let {
    title,
    meta = '',
    compact = false,
    class: className = '',
    right
  }: {
    title: string;
    meta?: string;
    compact?: boolean;
    class?: string;
    right?: Snippet;
  } = $props();
</script>

<div class="nasa-fig-plate {compact ? 'px-3 py-1' : 'py-1.5'} {className}">
  <div class="flex min-w-0 items-center gap-2">
    <span class="truncate font-semibold text-[var(--text-primary)]">{title}</span>
  </div>

  <div class="flex shrink-0 items-center gap-2.5">
    {#if meta}
      <span class="mc-mono hidden text-[11px] font-normal tracking-[0.04em] text-[var(--text-muted)] sm:inline">
        {meta}
      </span>
    {/if}
    {#if right}
      {@render right()}
    {/if}
  </div>
</div>
