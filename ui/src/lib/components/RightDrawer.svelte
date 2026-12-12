<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { WikiPage } from '$lib/types/cockpit';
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
  import WikiPanel from './WikiPanel.svelte';

  let activeWikiSlug = $state<string>('index');
  let draftContent = $state('');
  let syncedKey = $state<string | null>(null);

  let addingPage = $state(false);
  let newPageName = $state('');

  let editingGlobal = $state<'AGENTS.md' | 'CLAUDE.md' | null>(null);
  let draftGlobalContent = $state('');
  let expandedInstructionPath = $state<string | null>(null);
  let workspace = $derived(cockpit.activeWorkspace);
  let subagents = $derived(cockpit.activeSessionSubagents);
  let selectedSub = $derived(cockpit.selectedSubagent);
  let activeBindings = $derived(
    cockpit.activeSession.bindings.filter((b) => b.invalidated_at === null)
  );

  let wikiPages = $derived.by<WikiPage[]>(() => {
    const ws = workspace;
    if (!ws) return [];
    if (ws.wiki_pages && ws.wiki_pages.length > 0) return ws.wiki_pages;
    return [
      {
        slug: 'index',
        title: 'Index',
        rel_path: '.cockpit/wiki/index.md',
        content: ws.project_md,
        bytes: new TextEncoder().encode(ws.project_md).length,
        exists_on_disk: Boolean(ws.project_md)
      },
      {
        slug: 'log',
        title: 'Log',
        rel_path: '.cockpit/wiki/log.md',
        content: ws.memory_md,
        bytes: new TextEncoder().encode(ws.memory_md).length,
        exists_on_disk: Boolean(ws.memory_md)
      }
    ];
  });

  let activePage = $derived(
    wikiPages.find((p) => p.slug === activeWikiSlug) ?? wikiPages[0] ?? null
  );

  let instructions = $derived(workspace?.instructions ?? []);

  $effect(() => {
    const ws = workspace;
    const page = activePage;
    if (!ws || !page) {
      syncedKey = null;
      draftContent = '';
      return;
    }
    const key = `${ws.id}:${page.slug}:${ws.memory_sha256}`;
    if (syncedKey !== key) {
      syncedKey = key;
      activeWikiSlug = page.slug;
      draftContent = page.content;
    }
  });

  let isDirty = $derived(Boolean(activePage && draftContent !== activePage.content));
  let totalWikiBytes = $derived(
    wikiPages.reduce((sum, p) => sum + (p.slug === activePage?.slug ? new TextEncoder().encode(draftContent).length : p.bytes), 0)
  );
  const CONTEXT_SOFT_CAP = 16 * 1024;
  let wikiUsagePct = $derived(Math.min(100, Math.round((totalWikiBytes / CONTEXT_SOFT_CAP) * 100)));

  async function saveCurrentPage() {
    if (!workspace || !activePage) return;
    await cockpit.saveWikiPage(workspace.id, activePage.slug, draftContent);
  }

  async function createNewPage(e: SubmitEvent) {
    e.preventDefault();
    if (!workspace || !newPageName.trim()) return;
    const slug = newPageName
      .trim()
      .toLowerCase()
      .replace(/\.md$/i, '')
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '');
    if (!slug) return;
    const title = newPageName.trim().replace(/\.md$/i, '');
    const starter = `# ${title}\n\n`;
    const ok = await cockpit.saveWikiPage(workspace.id, slug, starter);
    if (ok) {
      activeWikiSlug = slug;
      draftContent = starter;
      newPageName = '';
      addingPage = false;
    }
  }

  async function removeCurrentPage() {
    if (!workspace || !activePage) return;
    if (activePage.slug === 'index' || activePage.slug === 'log') return;
    const slugToDelete = activePage.slug;
    activeWikiSlug = 'index';
    await cockpit.deleteWikiPage(workspace.id, slugToDelete);
  }

  function openGlobalEditor(filename: 'AGENTS.md' | 'CLAUDE.md') {
    if (editingGlobal === filename) {
      editingGlobal = null;
      return;
    }
    const existing = instructions.find(
      (d) => d.scope === 'global' && d.editable && d.label.endsWith(filename)
    );
    draftGlobalContent = existing?.content ?? '';
    editingGlobal = filename;
  }

  async function saveGlobalDoc() {
    if (!editingGlobal) return;
    const ok = await cockpit.saveGlobalInstruction(
      editingGlobal,
      draftGlobalContent,
      workspace?.id ?? null
    );
    if (ok) {
      editingGlobal = null;
    }
  }
</script>

<aside
  class="flex h-full w-[356px] shrink-0 flex-col border-l border-[var(--border-strong)] bg-[var(--bg-sidebar)] max-lg:fixed max-lg:right-0 max-lg:top-0 max-lg:z-30"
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
        onclick={() => {
          cockpit.rightDrawerTab = 'memory';
          if (workspace) void cockpit.refreshWorkspaceSnapshot(workspace.id);
        }}
      >
        <Icon name="layers" size={12} />
        <span>WIKI &amp; MEMORY</span>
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
            <FigurePlate title="Subagents" />
            <p class="mt-2.5 text-[12px] text-[var(--text-muted)]">
              No subagents dispatched
            </p>
          </div>
        </div>
      {:else}
        <FigurePlate title="Subagents" class="mb-2.5" />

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
                    {sub.tool_name.startsWith('swarm/@') ? sub.tool_name.slice(6) : sub.tool_name === 'consult_role' ? sub.args_json.role : mod?.display_name ?? shortModelLabel(sub.target_model ?? null)}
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
              title="Telemetry"
              meta={selectedSub.status.toUpperCase()}
            />

            <div class="grid grid-cols-2 gap-px border border-[var(--border-strong)] bg-[var(--line)] text-[11px]">
              <div class="bg-[var(--bg-surface)] p-2">
                <div class="mc-label text-[10px] text-[var(--text-muted)]">PROVIDER</div>
                <div class="mc-mono mt-0.5 uppercase font-medium text-[var(--text-primary)]">
                  {prov?.name ?? selectedSub.target_provider ?? '—'}
                </div>
              </div>
              <div class="bg-[var(--bg-surface)] p-2">
                <div class="mc-label text-[10px] text-[var(--text-muted)]">MODE</div>
                <div class="mc-mono mt-0.5 uppercase font-medium text-[var(--text-primary)]">
                  {selectedSub.target_mode ?? 'readonly'}
                </div>
              </div>
              {#if selectedSub.usage}
                <div class="col-span-2 bg-[var(--bg-surface)] p-2">
                  <div class="mc-label text-[10px] text-[var(--text-muted)]">TOKENS</div>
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
                <FigurePlate title="Prompt" class="mb-2" />
                <div
                  class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2.5 text-xs leading-relaxed text-[var(--text-secondary)]"
                >
                  {selectedSub.prompt_text}
                </div>
              </div>
            {/if}

            <div>
              <FigurePlate title="Output" class="mb-2" />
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
      {#key cockpit.activeSession.id + ':' + cockpit.activeSession.workspace_id + ':' + cockpit.activeSession.mode}
        <WikiPanel session={cockpit.activeSession.id} />
      {/key}
      {#if cockpit.activeSession.mode === 'chat' || !workspace}
        <div class="flex mt-4 items-center justify-center">
          <div class="w-full rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4">
            <FigurePlate title="Workspace" />
            <p class="mt-2.5 text-[12px] text-[var(--text-muted)]">
              Chat mode · No workspace attached
            </p>
            <button
              type="button"
              class="mt-3 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-[12px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--accent-paper)] hover:text-[var(--accent-paper)]"
              onclick={() => cockpit.switchMode('work')}
            >
              Attach project
            </button>
          </div>
        </div>
      {:else}
        <div class="space-y-4">
          <!-- Workspace card -->
          <div>
            <FigurePlate
              title="Workspace"
              meta={workspace.branch}
              class="mb-2"
            >
              {#snippet right()}
                <button
                  type="button"
                  class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  title="Refresh git status, files & wiki"
                  aria-label="Refresh workspace"
                  disabled={cockpit.inspectingWorkspaceId === workspace.id}
                  onclick={() => workspace && cockpit.refreshWorkspaceSnapshot(workspace.id)}
                >
                  <Icon
                    name="refresh"
                    size={11}
                    class={cockpit.inspectingWorkspaceId === workspace.id ? 'animate-spin' : ''}
                  />
                </button>
              {/snippet}
            </FigurePlate>
            <div class="rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3">
              <div class="flex items-center justify-between gap-2">
                <span class="nasa-title flex items-center gap-1.5 text-[13.5px] text-[var(--text-primary)]">
                  <Icon name="folder" size={12} class="text-[var(--accent-paper)]" />
                  <span>{workspace.name}</span>
                </span>
                {#if workspace.branch}
                  <span
                    class="mc-mono flex items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-secondary)]"
                  >
                    <Icon name="git-branch" size={10} />
                    <span>{workspace.branch}</span>
                  </span>
                {/if}
              </div>
              <p class="mc-mono mt-1.5 break-all text-[10.5px] leading-snug text-[var(--text-muted)]">
                {workspace.root_path}
              </p>
              <div class="mc-mono mt-2 flex items-center justify-between border-t border-[var(--line-muted)] pt-1.5 text-[10px] text-[var(--text-muted)]">
                <span>{workspace.sample_files.length} indexed files (@)</span>
                <span>{workspace.git_changes.length} git changes</span>
              </div>
            </div>
          </div>

          <!-- Per-Project LLM Wiki (.cockpit/wiki/*.md) -->
          <div>
            <FigurePlate
              title="Project wiki"
              meta=".cockpit/wiki/"
              class="mb-2"
            >
              {#snippet right()}
                <button
                  type="button"
                  class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  title="New wiki topic page"
                  aria-label="New wiki page"
                  onclick={() => (addingPage = !addingPage)}
                >
                  <Icon name="plus" size={11} />
                </button>
              {/snippet}
            </FigurePlate>

            {#if addingPage}
              <form
                onsubmit={createNewPage}
                class="mb-2 flex items-stretch gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2"
              >
                <input
                  type="text"
                  bind:value={newPageName}
                  placeholder="architecture, conventions…"
                  aria-label="New wiki page name"
                  class="mc-mono min-w-0 flex-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                />
                <button
                  type="submit"
                  disabled={!newPageName.trim()}
                  class="rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[11px] font-semibold text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)] disabled:opacity-40"
                >
                  Add
                </button>
              </form>
            {/if}

            <div class="surface-printout border border-[#111111]">
              <div class="flex items-stretch justify-between border-b border-[#111111] bg-[#FFFFFF]">
                <div class="flex min-w-0 flex-1 items-stretch overflow-x-auto divide-x divide-[#111111]">
                  {#each wikiPages as page (page.slug)}
                    <button
                      type="button"
                      class="mc-mono shrink-0 px-2.5 py-1.5 text-[10.5px] font-semibold tracking-[0.02em] transition-colors duration-100 ease-out {activePage?.slug === page.slug
                        ? 'bg-[#111111] text-white'
                        : 'text-[#524E48] hover:bg-[#F3F2EE]'}"
                      onclick={() => {
                        activeWikiSlug = page.slug;
                        draftContent = page.content;
                      }}
                      title={page.rel_path}
                    >
                      {page.slug}.md
                    </button>
                  {/each}
                </div>

                {#if isDirty}
                  <button
                    type="button"
                    class="mc-label shrink-0 bg-[#111111] px-2.5 py-1 text-[10px] text-white transition-opacity duration-100 ease-out hover:opacity-85"
                    onclick={saveCurrentPage}
                  >
                    SAVE
                  </button>
                {/if}
              </div>

              {#if activePage}
                <textarea
                  bind:value={draftContent}
                  rows="8"
                  placeholder={activePage.slug === 'index'
                    ? '# Project Wiki Index\nOverview, architecture notes, and [[topic]] links shared across all models…'
                    : activePage.slug === 'log'
                      ? '# Decision & Session Log\nKey decisions, gotchas, and findings…'
                      : `# ${activePage.title}\nNotes for this topic…`}
                  aria-label={activePage.rel_path}
                  class="mc-mono block w-full resize-y bg-white p-2.5 text-[11.5px] leading-relaxed text-[#111111] outline-none placeholder:text-[#706B64]"
                ></textarea>
                <div
                  class="mc-mono flex items-center justify-between border-t border-[#111111] bg-[#FFFFFF] px-2.5 py-1.5 text-[10px] uppercase text-[#524E48]"
                >
                  <span>
                    {wikiPages.filter((p) => p.exists_on_disk).length}/{wikiPages.length} pages · {formatBytes(totalWikiBytes)} ({wikiUsagePct}%)
                  </span>
                  <div class="flex items-center gap-2">
                    {#if activePage.slug !== 'index' && activePage.slug !== 'log'}
                      <button
                        type="button"
                        class="font-semibold uppercase text-[#FC3D21] hover:underline"
                        onclick={removeCurrentPage}
                      >
                        DELETE
                      </button>
                    {/if}
                    {#if !isDirty && activePage.exists_on_disk}
                      <span class="text-[#176B4D]">ON DISK</span>
                    {/if}
                  </div>
                </div>
              {/if}
            </div>
          </div>

          <!-- Global & Project Instructions (AGENTS.md / CLAUDE.md) -->
          <div>
            <FigurePlate
              title="Instructions"
              meta={`${instructions.length} active`}
              class="mb-2"
            >
              {#snippet right()}
                <button
                  type="button"
                  class="mc-mono text-[10px] font-semibold uppercase text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  onclick={() => openGlobalEditor('AGENTS.md')}
                >
                  {editingGlobal === 'AGENTS.md' ? 'Close' : 'Edit global'}
                </button>
              {/snippet}
            </FigurePlate>

            {#if editingGlobal}
              <div class="surface-printout mb-2 border border-[#111111]">
                <div class="flex items-center justify-between border-b border-[#111111] bg-[#FFFFFF] px-2.5 py-1.5">
                  <div class="flex items-center gap-1.5">
                    <button
                      type="button"
                      class="mc-mono px-1.5 py-0.5 text-[10px] font-semibold {editingGlobal === 'AGENTS.md'
                        ? 'bg-[#111111] text-white'
                        : 'text-[#524E48] hover:bg-[#F3F2EE]'}"
                      onclick={() => openGlobalEditor('AGENTS.md')}
                    >
                      AGENTS.md
                    </button>
                    <button
                      type="button"
                      class="mc-mono px-1.5 py-0.5 text-[10px] font-semibold {editingGlobal === 'CLAUDE.md'
                        ? 'bg-[#111111] text-white'
                        : 'text-[#524E48] hover:bg-[#F3F2EE]'}"
                      onclick={() => openGlobalEditor('CLAUDE.md')}
                    >
                      CLAUDE.md
                    </button>
                  </div>
                  <button
                    type="button"
                    class="mc-label bg-[#111111] px-2.5 py-0.5 text-[10px] text-white hover:opacity-85"
                    onclick={saveGlobalDoc}
                  >
                    SAVE
                  </button>
                </div>
                <textarea
                  bind:value={draftGlobalContent}
                  rows="5"
                  placeholder="Global instructions injected across all projects and models (~/.config/cockpit/{editingGlobal})…"
                  aria-label="Global {editingGlobal}"
                  class="mc-mono block w-full resize-y bg-white p-2.5 text-[11.5px] leading-relaxed text-[#111111] outline-none placeholder:text-[#706B64]"
                ></textarea>
              </div>
            {/if}

            {#if instructions.length === 0}
              <div class="rounded-[var(--radius-panel)] border border-[var(--line)] bg-[var(--bg-surface)] px-3 py-2 text-[11.5px] text-[var(--text-muted)]">
                No AGENTS.md or CLAUDE.md found yet. Click <strong class="text-[var(--text-secondary)]">Edit global</strong> to create one.
              </div>
            {:else}
              <div class="divide-y divide-[var(--line-muted)] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
                {#each instructions as doc (doc.path)}
                  <div>
                    <button
                      type="button"
                      class="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
                      onclick={() =>
                        (expandedInstructionPath =
                          expandedInstructionPath === doc.path ? null : doc.path)}
                      title={doc.path}
                    >
                      <span class="flex min-w-0 items-center gap-1.5">
                        <span
                          class="mc-mono rounded-[var(--radius-ctrl)] border px-1 py-0 text-[9px] font-semibold uppercase {doc.scope === 'global'
                            ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                            : 'border-[var(--line)] bg-[var(--bg-input)] text-[var(--text-secondary)]'}"
                        >
                          {doc.scope}
                        </span>
                        <span class="truncate text-[12px] font-medium text-[var(--text-primary)]">
                          {doc.label}
                        </span>
                      </span>
                      <span class="mc-mono shrink-0 text-[10px] text-[var(--text-muted)]">
                        {formatBytes(doc.bytes)}
                      </span>
                    </button>
                    {#if expandedInstructionPath === doc.path}
                      <pre
                        class="mc-mono max-h-[160px] overflow-auto border-t border-[var(--line-muted)] bg-[var(--bg-code)] p-2.5 text-[11px] leading-relaxed text-[var(--text-secondary)] whitespace-pre-wrap">{doc.content}</pre>
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}
          </div>

          {#if workspace.git_changes.length > 0}
            <div>
              <FigurePlate
                title="Git status"
                meta={`${workspace.git_changes.length} files`}
                class="mb-2"
              />
              <div class="max-h-[200px] divide-y divide-[var(--line-muted)] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
                {#each workspace.git_changes as change (change.path)}
                  <div class="mc-mono flex items-center gap-2 px-2.5 py-1.5 text-[11px]">
                    <span
                      class="w-4 shrink-0 text-center font-semibold {change.status === 'A'
                        ? 'text-[var(--accent-green)]'
                        : change.status === 'D'
                          ? 'text-[var(--accent-red)]'
                          : 'text-[var(--accent-amber-badge)]'}"
                    >
                      {change.status}
                    </span>
                    <span class="truncate text-[var(--text-secondary)]" title={change.path}>
                      {change.path}
                    </span>
                  </div>
                {/each}
              </div>
            </div>
          {/if}

          {#if activeBindings.length > 0}
            <div>
              <FigurePlate
                title="Active bindings"
                meta={`${activeBindings.length}`}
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
