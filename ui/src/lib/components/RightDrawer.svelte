<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import {
    formatBytes,
    formatDuration,
    formatRelativeTime,
    formatTokens,
    shortModelLabel
  } from '$lib/utils/format';
  import { renderMarkdown } from '$lib/utils/markdown';
  import Icon from './Icon.svelte';

  let memoryDocTab = $state<'project' | 'memory'>('memory');
  let draftProject = $state('');
  let draftMemory = $state('');
  let syncedWsId = $state<string | null>(null);

  let workspace = $derived(cockpit.activeWorkspace);
  let subagents = $derived(cockpit.activeSessionSubagents);
  let selectedSub = $derived(cockpit.selectedSubagent);
  let activeBindings = $derived(
    cockpit.activeSession.bindings.filter((b) => b.invalidated_at === null)
  );

  $effect(() => {
    const ws = workspace;
    if (!ws) {
      syncedWsId = null;
      draftProject = '';
      draftMemory = '';
      return;
    }
    if (syncedWsId !== ws.id) {
      syncedWsId = ws.id;
      draftProject = ws.project_md;
      draftMemory = ws.memory_md;
    }
  });

  let isMemoryDirty = $derived(
    Boolean(
      workspace && (draftProject !== workspace.project_md || draftMemory !== workspace.memory_md)
    )
  );

  let memoryBytes = $derived(new TextEncoder().encode(draftMemory).length);
  const MEMORY_SOFT_CAP = 16 * 1024;
  let memoryUsagePct = $derived(Math.min(100, Math.round((memoryBytes / MEMORY_SOFT_CAP) * 100)));

  function saveMemory() {
    if (!workspace) return;
    cockpit.saveWorkspaceMemory(workspace.id, draftProject, draftMemory);
  }

  function compactMemory() {
    if (!workspace) return;
    cockpit.compactWorkspaceMemory(workspace.id);
    draftMemory = workspace.memory_md;
  }
</script>

<aside
  class="flex h-full w-[330px] shrink-0 flex-col border-l border-[var(--border-subtle)] bg-[var(--bg-sidebar)] max-lg:fixed max-lg:right-0 max-lg:top-0 max-lg:z-30 max-lg:shadow-2xl"
  aria-label="Inspector"
>
  <div class="flex h-[50px] shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3">
    <div class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
      <button
        type="button"
        class="flex items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 py-1 text-xs font-medium transition {cockpit.rightDrawerTab ===
        'subagents'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.rightDrawerTab = 'subagents')}
      >
        <Icon name="bot" size={13} />
        <span>Subagents</span>
        {#if subagents.length > 0}
          <span class="tabular-nums text-[0.66rem] text-[var(--accent-blue)]">{subagents.length}</span>
        {/if}
      </button>

      <button
        type="button"
        class="flex items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 py-1 text-xs font-medium transition {cockpit.rightDrawerTab ===
        'memory'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.rightDrawerTab = 'memory')}
      >
        <Icon name="layers" size={13} />
        <span>Memory</span>
      </button>
    </div>

    <button
      type="button"
      class="shrink-0 rounded-md p-1.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
      onclick={() => (cockpit.rightDrawerOpen = false)}
      title="Close"
    >
      <Icon name="x" size={15} />
    </button>
  </div>

  <div class="flex-1 overflow-y-auto p-3.5">
    {#if cockpit.rightDrawerTab === 'subagents'}
      {#if subagents.length === 0}
        <div class="flex h-full items-center justify-center text-xs text-[var(--text-muted)]">
          No subagents
        </div>
      {:else}
        <div class="mb-3 space-y-1">
          {#each subagents as sub (sub.id)}
            {@const prov = cockpit.getProvider(sub.target_provider ?? null)}
            {@const mod = cockpit.getModel(sub.target_provider ?? null, sub.target_model ?? null)}
            <button
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-lg border px-2.5 py-2 text-left text-xs transition {selectedSub?.id ===
              sub.id
                ? 'border-[var(--accent-blue)]/50 bg-[var(--bg-active)]'
                : 'border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]'}"
              onclick={() => (cockpit.selectedSubagentId = sub.id)}
            >
              <div class="min-w-0">
                <div class="flex items-center gap-1.5">
                  <span class="h-1.5 w-1.5 rounded-full prov-dot-{prov?.accent ?? 'opencode'}"></span>
                  <span class="truncate font-medium text-[var(--text-primary)]">
                    {mod?.display_name ?? shortModelLabel(sub.target_model ?? null)}
                  </span>
                </div>
                <div class="mt-0.5 text-[0.66rem] text-[var(--text-muted)]">
                  {sub.target_mode ?? 'readonly'}
                </div>
              </div>
              <div class="shrink-0 text-right">
                <span
                  class="rounded px-1.5 py-[1px] text-[0.62rem] font-medium {sub.status === 'ok'
                    ? 'bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                    : sub.status === 'running'
                      ? 'bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]'
                      : 'bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
                >
                  {sub.status}
                </span>
                {#if sub.duration_ms !== null}
                  <div class="tabular-nums mt-0.5 text-[0.65rem] text-[var(--text-muted)]">
                    {formatDuration(sub.duration_ms)}
                  </div>
                {/if}
              </div>
            </button>
          {/each}
        </div>

        {#if selectedSub}
          {@const prov = cockpit.getProvider(selectedSub.target_provider ?? null)}
          <div class="space-y-3 border-t border-[var(--border-subtle)] pt-3">
            <div class="grid grid-cols-2 gap-1.5 text-[0.7rem]">
              <div class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                <div class="text-[0.62rem] uppercase text-[var(--text-muted)]">Provider</div>
                <div class="mt-0.5 font-medium text-[var(--text-primary)]">
                  {prov?.name ?? selectedSub.target_provider ?? '—'}
                </div>
              </div>
              <div class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                <div class="text-[0.62rem] uppercase text-[var(--text-muted)]">Mode</div>
                <div class="mt-0.5 font-medium text-[var(--text-primary)]">
                  {selectedSub.target_mode ?? 'readonly'}
                </div>
              </div>
              {#if selectedSub.usage}
                <div class="col-span-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                  <div class="text-[0.62rem] uppercase text-[var(--text-muted)]">Tokens</div>
                  <div class="tabular-nums mt-0.5 text-[var(--text-secondary)]">
                    {formatTokens(selectedSub.usage.input_tokens)} in ·
                    {formatTokens(selectedSub.usage.output_tokens)} out ·
                    {formatTokens(selectedSub.usage.cache_read_tokens)} cached
                  </div>
                </div>
              {/if}
            </div>

            {#if selectedSub.prompt_text}
              <div
                class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 text-xs leading-relaxed text-[var(--text-secondary)]"
              >
                {selectedSub.prompt_text}
              </div>
            {/if}

            <div class="md-prose rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 text-xs">
              {#if selectedSub.result_text}
                {@html renderMarkdown(selectedSub.result_text)}
              {:else}
                <span class="text-[var(--text-muted)]">…</span>
              {/if}
            </div>
          </div>
        {/if}
      {/if}
    {:else}
      {#if cockpit.activeSession.mode === 'chat' || !workspace}
        <div class="flex h-full flex-col items-center justify-center gap-3">
          <span class="text-xs text-[var(--text-muted)]">Chat mode</span>
          <button
            type="button"
            class="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            onclick={() => cockpit.switchMode('work')}
          >
            Attach project
          </button>
        </div>
      {:else}
        <div class="space-y-4">
          <div class="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
            <div class="flex items-center justify-between gap-2">
              <span class="flex items-center gap-1.5 text-xs font-semibold text-[var(--text-primary)]">
                <Icon name="folder" size={13} class="text-[var(--accent-blue)]" />
                {workspace.name}
              </span>
              <span
                class="flex items-center gap-1 rounded bg-[var(--bg-hover)] px-1.5 py-0.5 text-[0.66rem] text-[var(--text-secondary)]"
              >
                <Icon name="git-branch" size={11} />
                <span class="font-mono-code">{workspace.branch}</span>
              </span>
            </div>
            <p class="font-mono-code mt-1.5 break-all text-[0.65rem] leading-snug text-[var(--text-muted)]">
              {workspace.root_path}
            </p>
          </div>

          <div>
            <div class="mb-2 flex items-center justify-between">
              <div class="flex items-center gap-1">
                <button
                  type="button"
                  class="rounded-md px-2 py-1 text-xs font-medium transition {memoryDocTab === 'memory'
                    ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                    : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
                  onclick={() => (memoryDocTab = 'memory')}
                >
                  memory.md
                </button>
                <button
                  type="button"
                  class="rounded-md px-2 py-1 text-xs font-medium transition {memoryDocTab === 'project'
                    ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                    : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
                  onclick={() => (memoryDocTab = 'project')}
                >
                  project.md
                </button>
              </div>

              {#if isMemoryDirty}
                <button
                  type="button"
                  class="rounded-md bg-[var(--accent-blue)] px-2.5 py-1 text-[0.7rem] font-medium text-white hover:opacity-90"
                  onclick={saveMemory}
                >
                  Save
                </button>
              {/if}
            </div>

            {#if memoryDocTab === 'memory'}
              <textarea
                bind:value={draftMemory}
                rows="8"
                aria-label="memory.md"
                class="font-mono-code w-full resize-y rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] p-2.5 text-[0.73rem] leading-relaxed text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              ></textarea>
              <div class="mt-1.5 flex items-center justify-between text-[0.66rem] text-[var(--text-muted)]">
                <span class="tabular-nums">{formatBytes(memoryBytes)} / 16 KB ({memoryUsagePct}%)</span>
                {#if memoryBytes > 0}
                  <button
                    type="button"
                    class="text-[var(--accent-blue)] hover:underline"
                    onclick={compactMemory}
                  >
                    Compact
                  </button>
                {/if}
              </div>
            {:else}
              <textarea
                bind:value={draftProject}
                rows="8"
                aria-label="project.md"
                class="font-mono-code w-full resize-y rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] p-2.5 text-[0.73rem] leading-relaxed text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
              ></textarea>
            {/if}
          </div>

          {#if workspace.git_changes.length > 0}
            <div>
              <div class="mb-1.5 text-[0.65rem] font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                Git ({workspace.git_changes.length})
              </div>
              <div class="space-y-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                {#each workspace.git_changes as change (change.path)}
                  <div class="font-mono-code flex items-center gap-2 text-[0.7rem]">
                    <span
                      class="w-4 text-center font-semibold {change.status === 'A'
                        ? 'text-[var(--accent-green)]'
                        : change.status === 'D'
                          ? 'text-[var(--accent-red)]'
                          : 'text-[var(--accent-amber)]'}"
                    >
                      {change.status}
                    </span>
                    <span class="truncate text-[var(--text-secondary)]">{change.path}</span>
                  </div>
                {/each}
              </div>
            </div>
          {/if}

          {#if activeBindings.length > 0}
            <div>
              <div class="mb-1.5 text-[0.65rem] font-semibold uppercase tracking-wider text-[var(--text-muted)]">
                Bindings ({activeBindings.length})
              </div>
              <div class="space-y-1.5">
                {#each activeBindings as binding (binding.id)}
                  {@const prov = cockpit.getProvider(binding.provider_id)}
                  <div
                    class="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 text-xs"
                  >
                    <div class="flex items-center justify-between gap-2">
                      <div class="flex min-w-0 items-center gap-1.5">
                        <span class="h-1.5 w-1.5 rounded-full prov-dot-{prov?.accent ?? 'gemini'}"></span>
                        <span class="truncate font-medium text-[var(--text-primary)]">
                          {shortModelLabel(binding.model_id)}
                        </span>
                      </div>
                      <button
                        type="button"
                        class="shrink-0 rounded px-1.5 py-0.5 text-[0.66rem] text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--accent-amber)]"
                        onclick={() => cockpit.invalidateBinding(binding.id)}
                      >
                        Reset
                      </button>
                    </div>
                    <div class="font-mono-code mt-1 truncate text-[0.65rem] text-[var(--text-muted)]">
                      {binding.provider_session_id}
                    </div>
                    <div class="tabular-nums mt-1 flex items-center justify-between text-[0.65rem] text-[var(--text-muted)]">
                      <span>#{binding.last_synced_msg_seq}</span>
                      <span>{formatRelativeTime(binding.last_used_at)}</span>
                    </div>
                  </div>
                {/each}
              </div>
            </div>
          {/if}
        </div>
      {/if}
    {/if}
  </div>
</aside>
