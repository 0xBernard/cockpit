<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ModelSpec, ProviderProfile, ReasoningEffort } from '$lib/types/cockpit';
  import { formatContextWindow } from '$lib/utils/format';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';

  const EFFORTS: ReasoningEffort[] = ['low', 'medium', 'high', 'xhigh'];

  let query = $state('');
  let highlightedIdx = $state(0);

  let collapsed = $state<Record<string, boolean>>({});
  function rank(p: ProviderProfile) {
    if (p.id === cockpit.activeSession.active_provider) return 0;
    if (cockpit.providerStatus(p) === 'READY') return 1;
    if (p.enabled && p.health.reachable && p.health.authenticated !== false) return 2;
    return p.enabled ? 3 : 4;
  }

  let filteredGroups = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return cockpit.providers
      .map((provider) => {
        const models = provider.models.filter((m) => {
          if (!q) return true;
          return (
            m.display_name.toLowerCase().includes(q) ||
            m.model_id.toLowerCase().includes(q) ||
            provider.name.toLowerCase().includes(q) ||
            provider.transport.toLowerCase().includes(q)
          );
        });
        if (provider.id === cockpit.activeSession.active_provider) {
          const active = cockpit.activeSession.active_model;
          models.sort((a, b) => Number(b.model_id === active) - Number(a.model_id === active));
        }
        return { provider, models, expanded: !collapsed[provider.id] };
      })
      .filter((g) => g.models.length > 0)
      .sort((a, b) => rank(a.provider) - rank(b.provider));
  });

  let flatOptions = $derived.by(() => {
    const items: Array<{ provider: ProviderProfile; model: ModelSpec }> = [];
    for (const g of filteredGroups) {
      if (!g.expanded || !g.provider.enabled || cockpit.providerStatus(g.provider) === 'PAUSED') continue;
      for (const m of g.models) items.push({ provider: g.provider, model: m });
    }
    return items;
  });

  $effect(() => {
    if (highlightedIdx >= flatOptions.length) {
      highlightedIdx = Math.max(0, flatOptions.length - 1);
    }
  });

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      cockpit.modelPickerOpen = false;
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (flatOptions.length > 0) highlightedIdx = (highlightedIdx + 1) % flatOptions.length;
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (flatOptions.length > 0) {
        highlightedIdx = (highlightedIdx - 1 + flatOptions.length) % flatOptions.length;
      }
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const target = flatOptions[highlightedIdx];
      if (target) {
        cockpit.selectModel(target.provider.id, target.model.model_id);
      }
    }
  }
</script>

<!-- Backdrop -->
<button
  type="button"
  class="fixed inset-0 z-30 cursor-default bg-transparent"
  aria-label="Close model picker"
  onclick={() => (cockpit.modelPickerOpen = false)}
></button>

<!-- Popover opening upward from bottom composer -->
<div
  class="absolute bottom-full left-0 z-40 mb-2 w-[396px] max-w-[calc(100vw-2rem)] overflow-hidden rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Model selector"
>
  <div class="bg-[var(--bg-surface)] px-3 py-1">
    <FigurePlate title="Models" class="border-t-0 border-b-0" />
  </div>

  <div class="flex items-center gap-2 border-t border-b border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-2">
    <Icon name="search" size={13} class="text-[var(--text-muted)]" />
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="text"
      autofocus
      bind:value={query}
      oninput={() => { highlightedIdx = 0; collapsed = {}; }}
      onkeydown={handleKeydown}
      aria-label="Search models"
      class="mc-well-input w-full bg-transparent text-[12.5px] text-[var(--text-primary)] outline-none"
    />
    {#if query}
      <button
        type="button"
        class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
        aria-label="Clear search"
        onclick={() => (query = '')}
      >
        <Icon name="x" size={12} />
      </button>
    {/if}
  </div>

  <div class="max-h-[340px] overflow-y-auto divide-y divide-[var(--line)]">
    {#if filteredGroups.length === 0}
      <div class="py-6 text-center text-[12px] text-[var(--text-muted)]">
        No matching models
      </div>
    {:else}
      {#each filteredGroups as group (group.provider.id)}
        <div>
          <!-- Provider spec metadata bar -->
          <button type="button" aria-expanded={group.expanded}
            onclick={() => { collapsed[group.provider.id] = group.expanded; highlightedIdx = 0; }}
            class="flex w-full items-center justify-between border-b border-[var(--line)] bg-[var(--bg-surface)] px-3 py-1.5">
            <span class="flex items-center gap-1.5">
              <Icon name={group.expanded ? 'chevron-down' : 'chevron-right'} size={12} />
              <span
                class="mc-lamp {cockpit.providerStatus(group.provider) === 'READY'
                  ? `prov-dot-${group.provider.accent}`
                  : 'bg-[var(--text-muted)] opacity-50'}"
              ></span>
              <span class="mc-label text-[var(--text-secondary)]">
                {group.provider.name}
              </span>
              <span class="mc-mono text-[10px] text-[var(--text-muted)]">·</span>
              <span class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">
                {group.provider.transport}
              </span>
            </span>
            <span
              class="mc-label text-[10px] {!group.provider.enabled
                ? 'text-[var(--accent-amber-badge)]'
                : cockpit.providerStatus(group.provider) === 'READY'
                  ? 'text-[var(--accent-green)]'
                  : 'text-[var(--accent-amber-badge)]'}"
            >
              {cockpit.providerStatus(group.provider)}
            </span>
          </button>

          {#if group.expanded}
          <div class="py-0.5">
            {#each group.models as model (model.model_id)}
              {@const isSelected =
                cockpit.activeSession.active_provider === group.provider.id &&
                cockpit.activeSession.active_model === model.model_id}
              {@const flatIndex = flatOptions.findIndex(
                (o) => o.provider.id === group.provider.id && o.model.model_id === model.model_id
              )}
              {@const warm = cockpit.activeSession.bindings.some(
                (b) =>
                  b.invalidated_at === null &&
                  b.provider_id === group.provider.id &&
                  b.model_id === model.model_id
              )}
              <button
                type="button"
                disabled={!group.provider.enabled || cockpit.providerStatus(group.provider) === 'PAUSED'}
                class="flex w-full items-center justify-between gap-2 border-l-2 px-3 py-1.5 text-left transition-colors duration-100 ease-out {isSelected
                  ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                  : flatIndex === highlightedIdx && group.provider.enabled
                    ? 'border-l-transparent bg-[var(--bg-hover)]'
                    : group.provider.enabled
                      ? 'border-l-transparent hover:bg-[var(--bg-hover)]'
                      : 'border-l-transparent opacity-45'}"
                onmouseenter={() => {
                  if (group.provider.enabled && flatIndex >= 0) highlightedIdx = flatIndex;
                }}
                onclick={() => cockpit.selectModel(group.provider.id, model.model_id)}
              >
                <div class="min-w-0">
                  <div class="flex items-center gap-1.5">
                    <span class="nasa-title truncate text-[13px] text-[var(--text-primary)]">
                      {model.display_name}
                    </span>
                    {#if warm}
                      <span
                        class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] px-1 py-0 text-[9.5px] font-semibold uppercase text-[var(--accent-green)]"
                      >
                        WARM
                      </span>
                    {/if}
                  </div>
                  <div class="mc-mono truncate text-[10px] text-[var(--text-muted)]">
                    {model.model_id}
                  </div>
                </div>

                <div class="flex shrink-0 items-center gap-2">
                  {#if model.context_window}
                    <span class="mc-mono text-[10px] uppercase text-[var(--text-muted)]">
                      {formatContextWindow(model.context_window)}
                    </span>
                  {/if}
                  <span class="w-4 text-right text-[var(--accent-paper)]">
                    {#if isSelected}
                      <Icon name="check" size={13} />
                    {/if}
                  </span>
                </div>
              </button>
            {/each}
          </div>
          {/if}
        </div>
      {/each}
    {/if}
  </div>

  {#if cockpit.activeModel.supports_reasoning}
    <div
      class="flex items-center justify-between border-t border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-2"
    >
      <span class="mc-label flex items-center gap-1.5 text-[var(--text-secondary)]">
        <Icon name="brain" size={12} />
        <span>EFFORT</span>
      </span>
      <div
        class="flex items-center rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] divide-x divide-[var(--line)]"
      >
        {#each cockpit.activeModel.effort_levels ?? EFFORTS as lvl (lvl)}
          <button
            type="button"
            class="mc-label px-2 py-0.5 text-[10px] transition-colors duration-100 ease-out {cockpit.activeSession
              .reasoning_effort === lvl
              ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
              : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
            onclick={() => cockpit.setReasoningEffort(lvl)}
          >
            {lvl}
          </button>
        {/each}
      </div>
    </div>
  {/if}
</div>
