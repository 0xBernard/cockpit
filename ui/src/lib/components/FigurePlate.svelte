<script lang="ts">
  import type { Snippet } from 'svelte';

  let {
    fig,
    title,
    code,
    meta = '',
    compact = false,
    class: className = '',
    right
  }: {
    fig: string;
    title: string;
    code: string;
    meta?: string;
    compact?: boolean;
    class?: string;
    right?: Snippet;
  } = $props();
</script>

<div
  class="nasa-fig-plate {compact ? 'px-3 py-1' : 'py-1.5'} {className}"
>
  <div class="flex min-w-0 items-center gap-2">
    <span class="shrink-0 font-semibold text-[var(--text-primary)]">{fig}</span>
    <span class="shrink-0 text-[var(--text-muted)]" aria-hidden="true">—</span>
    <span class="truncate text-[var(--text-secondary)]">{title}</span>
  </div>

  <div class="flex shrink-0 items-center gap-2.5">
    {#if meta}
      <span class="hidden text-[10px] text-[var(--text-muted)] sm:inline">{meta}</span>
      <span class="hidden text-[var(--text-muted)] sm:inline" aria-hidden="true">·</span>
    {/if}
    {#if right}
      {@render right()}
    {/if}
    <span class="text-[10px] font-medium text-[var(--text-muted)]">{code}</span>
  </div>
</div>
