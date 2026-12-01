<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ModelSpec, ProviderProfile, ReasoningEffort } from '$lib/types/cockpit';
  import { formatContextWindow } from '$lib/utils/format';
  import Icon from './Icon.svelte';

  const EFFORTS: ReasoningEffort[] = ['low', 'medium', 'high', 'xhigh'];

  let query = $state('');
  let highlightedIdx = $state(0);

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
        return { provider, models };
      })
      .filter((g) => g.models.length > 0);
  });

  let flatOptions = $derived.by(() => {
    const items: Array<{ provider: ProviderProfile; model: ModelSpec }> = [];
    for (const g of filteredGroups) {
      if (!g.provider.enabled) continue;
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
  class="absolute bottom-full left-0 z-40 mb-2 w-[380px] max-w-[calc(100vw-2rem)] overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
  style="box-shadow: var(--shadow-popover);"
  role="dialog"
  aria-label="Model selector"
>
  <div class="flex items-center gap-2 border-b border-[var(--border-subtle)] px-3 py-2">
    <Icon name="search" size={14} class="text-[var(--text-muted)]" />
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="text"
      autofocus
      bind:value={query}
      onkeydown={handleKeydown}
      placeholder="Search models…"
      class="w-full bg-transparent text-xs text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
    />
    {#if query}
      <button
        type="button"
        class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
        onclick={() => (query = '')}
      >
        <Icon name="x" size={13} />
      </button>
    {/if}
  </div>

  <div class="max-h-[340px] overflow-y-auto p-1.5">
    {#if filteredGroups.length === 0}
      <div class="py-6 text-center text-xs text-[var(--text-muted)]">No models</div>
    {:else}
      {#each filteredGroups as group (group.provider.id)}
        <div class="mb-2 last:mb-0">
          <div class="flex items-center justify-between px-2.5 py-1">
            <div class="flex items-center gap-1.5">
              <span
                class="h-2 w-2 rounded-full {group.provider.health.reachable
                  ? `prov-dot-${group.provider.accent}`
                  : 'bg-[var(--text-muted)] opacity-50'}"
              ></span>
              <span class="text-[0.68rem] font-semibold uppercase tracking-wider text-[var(--text-secondary)]">
                {group.provider.name}
              </span>
              <span class="font-mono-code text-[0.62rem] text-[var(--text-muted)]">
                {group.provider.transport}
              </span>
            </div>
            <span
              class="text-[0.62rem] {!group.provider.enabled
                ? 'text-[var(--accent-amber)]'
                : group.provider.health.reachable
                  ? 'text-[var(--accent-green)]'
                  : 'text-[var(--accent-amber)]'}"
            >
              {!group.provider.enabled
                ? 'disabled'
                : group.provider.health.reachable
                  ? 'online'
                  : 'offline'}
            </span>
          </div>

          <div class="space-y-0.5">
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
                disabled={!group.provider.enabled}
                class="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition {flatIndex ===
                highlightedIdx && group.provider.enabled
                  ? 'bg-[var(--bg-active)]'
                  : group.provider.enabled
                    ? 'hover:bg-[var(--bg-hover)]'
                    : 'opacity-45'}"
                onmouseenter={() => {
                  if (group.provider.enabled && flatIndex >= 0) highlightedIdx = flatIndex;
                }}
                onclick={() => cockpit.selectModel(group.provider.id, model.model_id)}
              >
                <div class="min-w-0">
                  <div class="flex items-center gap-1.5">
                    <span class="truncate text-xs font-medium text-[var(--text-primary)]">
                      {model.display_name}
                    </span>
                    {#if warm}
                      <span
                        class="rounded bg-[var(--accent-green-soft)] px-1.5 py-[1px] text-[0.6rem] font-medium text-[var(--accent-green)]"
                      >
                        warm
                      </span>
                    {/if}
                  </div>
                  <div class="font-mono-code truncate text-[0.64rem] text-[var(--text-muted)]">
                    {model.model_id}
                  </div>
                </div>

                <div class="flex shrink-0 items-center gap-2">
                  {#if model.context_window}
                    <span class="tabular-nums text-[0.65rem] text-[var(--text-muted)]">
                      {formatContextWindow(model.context_window)}
                    </span>
                  {/if}
                  <span class="w-4 text-right text-[var(--accent-blue)]">
                    {#if isSelected}
                      <Icon name="check" size={14} />
                    {/if}
                  </span>
                </div>
              </button>
            {/each}
          </div>
        </div>
      {/each}
    {/if}
  </div>

  {#if cockpit.activeModel.supports_reasoning}
    <div
      class="flex items-center justify-between border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2"
    >
      <span class="flex items-center gap-1.5 text-[0.7rem] font-medium text-[var(--text-secondary)]">
        <Icon name="brain" size={12} />
        <span>Effort</span>
      </span>
      <div class="flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-input)] p-0.5">
        {#each cockpit.activeModel.effort_levels ?? EFFORTS as lvl (lvl)}
          <button
            type="button"
            class="rounded px-2 py-0.5 text-[0.68rem] font-medium capitalize transition {cockpit.activeSession
              .reasoning_effort === lvl
              ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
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
