<script lang="ts">
  import Icon from './Icon.svelte';

  let {
    dwgNo = 'CKPT-001',
    rev = 'REV C',
    sheet = 'SHEET 1 OF 1',
    scale = 'SCALE —',
    serial = ''
  }: {
    dwgNo?: string;
    rev?: string;
    sheet?: string;
    scale?: string;
    serial?: string;
  } = $props();

  let collapsed = $state(false);
</script>

<aside
  class="hidden h-full shrink-0 flex-col border-l border-[var(--border-strong)] bg-[var(--bg-sidebar)] select-none md:flex {collapsed
    ? 'w-[22px]'
    : 'w-[34px]'}"
  aria-label="Drawing sheet title block"
>
  <!-- Collapse / expand toggle cell aligned to 44px annunciator strip -->
  <button
    type="button"
    class="flex h-11 w-full shrink-0 items-center justify-center border-b border-[var(--border-strong)] text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
    onclick={() => (collapsed = !collapsed)}
    title={collapsed ? 'Expand title block' : 'Collapse title block'}
    aria-label={collapsed ? 'Expand title block' : 'Collapse title block'}
  >
    <Icon name={collapsed ? 'chevron-right' : 'chevron-down'} size={11} class={collapsed ? 'rotate-180' : '-rotate-90'} />
  </button>

  {#if collapsed}
    <button
      type="button"
      class="flex flex-1 flex-col items-center justify-between py-4 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
      onclick={() => (collapsed = false)}
      title="Expand drawing title block"
    >
      <span class="nasa-vertical-text mc-mono text-[8.5px] font-semibold uppercase tracking-[0.14em] text-[var(--text-secondary)]">
        {dwgNo}
      </span>
      <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.12em]">
        {rev}
      </span>
    </button>
  {:else}
    <div class="flex min-h-0 flex-1 flex-col divide-y divide-[var(--line)]">
      <!-- Block 1: Mark & Program Title -->
      <div class="flex min-h-0 flex-1 flex-col items-center justify-start gap-2.5 overflow-hidden py-3">
        <span class="nasa-vertical-text mc-mono text-[9.5px] font-semibold uppercase tracking-[0.16em] text-[var(--text-primary)]">
          COCKPIT
        </span>
        <span class="h-px w-3 shrink-0 bg-[var(--border-strong)]" aria-hidden="true"></span>
        <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.1em] text-[var(--text-muted)]">
          FLIGHT OPERATIONS CONSOLE
        </span>
      </div>

      <!-- Block 2: Drawing Number -->
      <div class="grid min-h-[118px] shrink-0 place-items-center py-2">
        <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.09em] text-[var(--text-muted)]">
          DWG NO. <strong class="font-semibold text-[var(--text-primary)]">{dwgNo}</strong>
        </span>
      </div>

      <!-- Block 3: Revision & Serial -->
      <div class="grid min-h-[96px] shrink-0 place-items-center py-2">
        <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.09em] text-[var(--text-secondary)]">
          <strong class="font-semibold text-[var(--text-primary)]">{rev}</strong>{#if serial}<span class="text-[var(--text-muted)]"> · {serial}</span>{/if}
        </span>
      </div>

      <!-- Block 4: Sheet -->
      <div class="grid min-h-[96px] shrink-0 place-items-center py-2">
        <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.09em] text-[var(--text-secondary)]">
          {sheet}
        </span>
      </div>

      <!-- Block 5: Scale -->
      <div class="grid min-h-[68px] shrink-0 place-items-center bg-[var(--bg-surface)] py-2">
        <span class="nasa-vertical-text mc-mono text-[8.5px] uppercase tracking-[0.09em] text-[var(--text-muted)]">
          {scale}
        </span>
      </div>
    </div>
  {/if}
</aside>
