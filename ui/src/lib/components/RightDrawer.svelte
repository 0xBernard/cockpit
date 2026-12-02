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
  import FigurePlate from './FigurePlate.svelte';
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
  class="flex h-full w-[340px] shrink-0 flex-col border-l border-[var(--border-strong)] bg-[var(--bg-sidebar)] max-lg:fixed max-lg:right-0 max-lg:top-0 max-lg:z-30"
  style="box-shadow: var(--shadow-popover);"
  aria-label="Inspector"
>
  <!-- 44px flush top header bar aligned with Annunciator Strip -->
  <div class="flex h-11 shrink-0 items-stretch justify-between border-b border-[var(--border-strong)]">
    <div class="flex flex-1 items-stretch divide-x divide-[var(--line)]">
      <button
        type="button"
        class="mc-label flex flex-1 items-center justify-center gap-1.5 border-b-2 text-[10.5px] transition-colors duration-100 ease-out {cockpit.rightDrawerTab ===
        'subagents'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.rightDrawerTab = 'subagents')}
      >
        <Icon name="bot" size={12} />
        <span>SUBAGENTS</span>
        {#if subagents.length > 0}
          <span class="mc-mono text-[10px] text-[var(--accent-paper)]">{subagents.length}</span>
        {/if}
      </button>

      <button
        type="button"
        class="mc-label flex flex-1 items-center justify-center gap-1.5 border-b-2 text-[10.5px] transition-colors duration-100 ease-out {cockpit.rightDrawerTab ===
        'memory'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.rightDrawerTab = 'memory')}
      >
        <Icon name="layers" size={12} />
        <span>MEMORY</span>
      </button>
    </div>

    <button
      type="button"
      class="flex h-full w-10 shrink-0 items-center justify-center border-l border-[var(--line)] text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
      onclick={() => (cockpit.rightDrawerOpen = false)}
      title="Close"
      aria-label="Close inspector"
    >
      <Icon name="x" size={14} />
    </button>
  </div>

  <div class="flex-1 overflow-y-auto p-3.5">
    {#if cockpit.rightDrawerTab === 'subagents'}
      {#if subagents.length === 0}
        <div class="flex h-full items-center justify-center">
          <div class="w-full rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4">
            <FigurePlate fig="FIG. 00" title="NO SIGNAL" code="CKPT-001/03" />
            <p class="mc-mono mt-2.5 text-[10.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
              NO SUBAGENTS DISPATCHED
            </p>
          </div>
        </div>
      {:else}
        <FigurePlate fig="FIG. 03" title="SUBAGENTS" code="CKPT-001/03" class="mb-2.5" />

        <div class="mb-3 divide-y divide-[var(--line-muted)] rounded-[var(--radius-panel)] border border-[var(--border-strong)]">
          {#each subagents as sub (sub.id)}
            {@const prov = cockpit.getProvider(sub.target_provider ?? null)}
            {@const mod = cockpit.getModel(sub.target_provider ?? null, sub.target_model ?? null)}
            <button
              type="button"
              class="flex w-full items-center justify-between gap-2 border-l-2 px-2.5 py-2 text-left text-xs transition-colors duration-100 ease-out {selectedSub?.id ===
              sub.id
                ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)]'
                : 'border-l-transparent bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]'}"
              onclick={() => (cockpit.selectedSubagentId = sub.id)}
            >
              <div class="min-w-0">
                <div class="flex items-center gap-1.5">
                  <span class="mc-lamp prov-dot-{prov?.accent ?? 'opencode'}"></span>
                  <span class="mc-mono truncate text-[11px] font-medium uppercase text-[var(--text-primary)]">
                    {mod?.display_name ?? shortModelLabel(sub.target_model ?? null)}
                  </span>
                </div>
                <div class="mc-mono mt-0.5 text-[10px] uppercase text-[var(--text-muted)]">
                  {sub.target_mode ?? 'readonly'}
                </div>
              </div>
              <div class="shrink-0 text-right">
                <span
                  class="mc-mono rounded-[var(--radius-ctrl)] border px-1.5 py-0 text-[9.5px] font-semibold uppercase {sub.status === 'ok'
                    ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                    : sub.status === 'running'
                      ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                      : 'border-[var(--accent-red-border)] bg-[var(--accent-red-soft)] text-[var(--accent-red)]'}"
                >
                  {sub.status}
                </span>
                {#if sub.duration_ms !== null}
                  <div class="mc-mono mt-0.5 text-[10px] text-[var(--text-muted)]">
                    {formatDuration(sub.duration_ms)}
                  </div>
                {/if}
              </div>
            </button>
          {/each}
        </div>

        {#if selectedSub}
          {@const prov = cockpit.getProvider(selectedSub.target_provider ?? null)}
          <div class="space-y-3.5 pt-1">
            <FigurePlate
              fig="FIG. 04"
              title="TELEMETRY"
              meta={selectedSub.status.toUpperCase()}
              code="CKPT-001/04"
            />

            <!-- 1px hairline-ruled metadata grid -->
            <div class="grid grid-cols-2 gap-px border border-[var(--border-strong)] bg-[var(--line)] text-[11px]">
              <div class="bg-[var(--bg-surface)] p-2">
                <div class="mc-label text-[9.5px] text-[var(--text-muted)]">PROVIDER</div>
                <div class="mc-mono mt-0.5 uppercase font-medium text-[var(--text-primary)]">
                  {prov?.name ?? selectedSub.target_provider ?? '—'}
                </div>
              </div>
              <div class="bg-[var(--bg-surface)] p-2">
                <div class="mc-label text-[9.5px] text-[var(--text-muted)]">MODE</div>
                <div class="mc-mono mt-0.5 uppercase font-medium text-[var(--text-primary)]">
                  {selectedSub.target_mode ?? 'readonly'}
                </div>
              </div>
              {#if selectedSub.usage}
                <div class="col-span-2 bg-[var(--bg-surface)] p-2">
                  <div class="mc-label text-[9.5px] text-[var(--text-muted)]">TOKENS</div>
                  <div class="mc-mono mt-0.5 text-[var(--text-secondary)]">
                    {formatTokens(selectedSub.usage.input_tokens)} IN ·
                    {formatTokens(selectedSub.usage.output_tokens)} OUT ·
                    {formatTokens(selectedSub.usage.cache_read_tokens)} CACHE
                  </div>
                </div>
              {/if}
            </div>

            {#if selectedSub.prompt_text}
              <div>
                <FigurePlate fig="FIG. 05" title="PROMPT" code="CKPT-001/05" class="mb-2" />
                <div
                  class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2.5 text-xs leading-relaxed text-[var(--text-secondary)]"
                >
                  {selectedSub.prompt_text}
                </div>
              </div>
            {/if}

            <div>
              <FigurePlate fig="FIG. 06" title="OUTPUT" code="CKPT-001/06" class="mb-2" />
              <div
                class="md-prose rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3 text-xs"
              >
                {#if selectedSub.result_text}
                  {@html renderMarkdown(selectedSub.result_text)}
                {:else}
                  <span class="mc-mono text-[11px] text-[var(--text-muted)]">…</span>
                {/if}
              </div>
            </div>
          </div>
        {/if}
      {/if}
    {:else}
      {#if cockpit.activeSession.mode === 'chat' || !workspace}
        <div class="flex h-full items-center justify-center">
          <div class="w-full rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4">
            <FigurePlate fig="FIG. 00" title="NO SIGNAL" code="CKPT-001/03" />
            <p class="mc-mono mt-2.5 text-[10.5px] uppercase tracking-[0.06em] text-[var(--text-muted)]">
              CHAT MODE · NO WORKSPACE ATTACHED
            </p>
            <button
              type="button"
              class="mc-label mt-3 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[10px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper)] hover:text-[var(--accent-paper)]"
              onclick={() => cockpit.switchMode('work')}
            >
              ATTACH PROJECT
            </button>
          </div>
        </div>
      {:else}
        <div class="space-y-4">
          <!-- FIG. 03 — WORKSPACE -->
          <div>
            <FigurePlate
              fig="FIG. 03"
              title="WORKSPACE"
              meta={workspace.branch.toUpperCase()}
              code="CKPT-001/03"
              class="mb-2"
            />
            <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3">
              <div class="flex items-center justify-between gap-2">
                <span class="nasa-title flex items-center gap-1.5 text-[13.5px] text-[var(--text-primary)]">
                  <Icon name="folder" size={12} class="text-[var(--accent-paper)]" />
                  <span>{workspace.name}</span>
                </span>
                <span
                  class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-secondary)]"
                >
                  <Icon name="git-branch" size={10} />
                  <span>{workspace.branch}</span>
                </span>
              </div>
              <p class="mc-mono mt-1.5 break-all text-[10.5px] leading-snug text-[var(--text-muted)]">
                {workspace.root_path}
              </p>
            </div>
          </div>

          <!-- FIG. 04 — RUNBOOK DOCS (NASA 04 printout register; black rules only, no competing red band) -->
          <div>
            <FigurePlate fig="FIG. 04" title="RUNBOOK DOCS" code="CKPT-001/04" class="mb-2" />
            <div class="surface-printout border border-[#111111]">
              <div class="flex items-stretch justify-between border-b border-[#111111] bg-[#FFFFFF]">
                <div class="flex items-stretch divide-x divide-[#111111]">
                  <button
                    type="button"
                    class="mc-mono px-2.5 py-1.5 text-[10.5px] font-semibold uppercase tracking-[0.04em] transition-colors duration-100 ease-out {memoryDocTab === 'memory'
                      ? 'bg-[#111111] text-white'
                      : 'text-[#58544E] hover:bg-[#F3F2EE]'}"
                    onclick={() => (memoryDocTab = 'memory')}
                  >
                    memory.md
                  </button>
                  <button
                    type="button"
                    class="mc-mono px-2.5 py-1.5 text-[10.5px] font-semibold uppercase tracking-[0.04em] transition-colors duration-100 ease-out {memoryDocTab === 'project'
                      ? 'bg-[#111111] text-white'
                      : 'text-[#58544E] hover:bg-[#F3F2EE]'}"
                    onclick={() => (memoryDocTab = 'project')}
                  >
                    project.md
                  </button>
                </div>

                {#if isMemoryDirty}
                  <button
                    type="button"
                    class="mc-label bg-[#111111] px-2.5 py-1 text-[10px] text-white transition-opacity duration-100 ease-out hover:opacity-85"
                    onclick={saveMemory}
                  >
                    SAVE
                  </button>
                {/if}
              </div>

              {#if memoryDocTab === 'memory'}
                <textarea
                  bind:value={draftMemory}
                  rows="8"
                  aria-label="memory.md"
                  class="mc-mono block w-full resize-y bg-white p-2.5 text-[11.5px] leading-relaxed text-[#111111] outline-none"
                ></textarea>
                <div
                  class="mc-mono flex items-center justify-between border-t border-[#111111] bg-[#FFFFFF] px-2.5 py-1.5 text-[10px] uppercase text-[#58544E]"
                >
                  <span>{formatBytes(memoryBytes)} · 16 KB · {memoryUsagePct}%</span>
                  {#if memoryBytes > 0}
                    <button
                      type="button"
                      class="font-semibold uppercase text-[#111111] underline underline-offset-2 hover:text-[#FC3D21]"
                      onclick={compactMemory}
                    >
                      COMPACT
                    </button>
                  {/if}
                </div>
              {:else}
                <textarea
                  bind:value={draftProject}
                  rows="8"
                  aria-label="project.md"
                  class="mc-mono block w-full resize-y bg-white p-2.5 text-[11.5px] leading-relaxed text-[#111111] outline-none"
                ></textarea>
              {/if}
            </div>
          </div>

          {#if workspace.git_changes.length > 0}
            <div>
              <FigurePlate
                fig="FIG. 05"
                title="GIT STATUS"
                meta={`${workspace.git_changes.length} FILES`}
                code="CKPT-001/05"
                class="mb-2"
              />
              <div class="divide-y divide-[var(--line-muted)] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
                {#each workspace.git_changes as change (change.path)}
                  <div class="mc-mono flex items-center gap-2 px-2.5 py-1.5 text-[11px]">
                    <span
                      class="w-4 text-center font-semibold {change.status === 'A'
                        ? 'text-[var(--accent-green)]'
                        : change.status === 'D'
                          ? 'text-[var(--accent-red)]'
                          : 'text-[var(--accent-amber-badge)]'}"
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
              <FigurePlate
                fig="FIG. 06"
                title="ACTIVE BINDINGS"
                meta={`${activeBindings.length}`}
                code="CKPT-001/06"
                class="mb-2"
              />
              <div class="divide-y divide-[var(--line-muted)] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
                {#each activeBindings as binding (binding.id)}
                  {@const prov = cockpit.getProvider(binding.provider_id)}
                  <div class="p-2.5 text-xs">
                    <div class="flex items-center justify-between gap-2">
                      <div class="flex min-w-0 items-center gap-1.5">
                        <span class="mc-lamp prov-dot-{prov?.accent ?? 'gemini'}"></span>
                        <span class="mc-mono truncate text-[11px] font-medium uppercase text-[var(--text-primary)]">
                          {shortModelLabel(binding.model_id)}
                        </span>
                      </div>
                      <button
                        type="button"
                        class="mc-label shrink-0 rounded-[var(--radius-ctrl)] border border-[var(--line)] px-1.5 py-0.5 text-[9.5px] text-[var(--text-muted)] transition-colors duration-100 ease-out hover:border-[var(--accent-amber-border)] hover:text-[var(--accent-amber-badge)]"
                        onclick={() => cockpit.invalidateBinding(binding.id)}
                      >
                        RESET
                      </button>
                    </div>
                    <div class="mc-mono mt-1 truncate text-[10px] text-[var(--text-muted)]">
                      {binding.provider_session_id}
                    </div>
                    <div class="mc-mono mt-1 flex items-center justify-between text-[10px] uppercase text-[var(--text-muted)]">
                      <span>SEQ #{binding.last_synced_msg_seq}</span>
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
