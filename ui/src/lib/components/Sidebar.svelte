<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { QuotaWindow, Session } from '$lib/types/cockpit';
  import { formatRelativeTime } from '$lib/utils/format';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';

  let addingProject = $state(false);
  let newProjName = $state('');
  let newProjPath = $state('');
  let editingId = $state<string | null>(null);
  let editTitle = $state('');
  const hasLimitData = $derived(
    cockpit.quotas.some((quota) =>
      quota.windows.some((w) => w.used_percent !== null || w.used_label || w.limit_label),
    ),
  );

  function startRename(s: Session, e: MouseEvent) {
    e.stopPropagation();
    editingId = s.id;
    editTitle = s.title;
  }

  function commitRename(sessionId: string) {
    if (editTitle.trim()) {
      cockpit.renameSession(sessionId, editTitle);
    }
    editingId = null;
  }

  function submitProject(e: SubmitEvent) {
    e.preventDefault();
    if (!newProjName.trim() || !newProjPath.trim()) return;
    cockpit.addWorkspace(newProjName, newProjPath);
    newProjName = '';
    newProjPath = '';
    addingProject = false;
  }

  function quotaBarColor(pct: number | null): string {
    if (pct === null) return 'bg-[var(--border-strong)]';
    if (pct >= 90) return 'bg-[var(--accent-red)]';
    if (pct >= 75) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

  function shortWindowValue(w: QuotaWindow): string {
    if (w.used_percent !== null) return `${Math.round(w.used_percent)}%`;
    if (w.used_label) return w.used_label.split(' ')[0];
    return '—';
  }
</script>

<aside
  class="flex h-full w-[272px] shrink-0 flex-col border-r border-[var(--border-strong)] bg-[var(--bg-sidebar)] select-none"
  aria-label="Sidebar"
>
  <!-- Top brand rail aligned 44px with Annunciator Strip: NASA Worm wordmark -->
  <div class="flex h-11 shrink-0 items-center justify-between border-b border-[var(--border-strong)]">
    <button
      type="button"
      class="flex h-full min-w-0 flex-1 items-center px-3.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
      onclick={() => (cockpit.activeView = 'chat')}
      title="Cockpit"
    >
      <WormWordmark width={132} class="text-[var(--nasa-red)]" />
    </button>

    <div class="flex h-full shrink-0 items-center border-l border-[var(--line)]">
      <button
        type="button"
        class="flex h-full w-9 items-center justify-center border-r border-[var(--line)] text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Command Palette (Ctrl+K)"
        aria-label="Command Palette"
        onclick={() => (cockpit.commandPaletteOpen = true)}
      >
        <Icon name="command" size={14} />
      </button>
      <button
        type="button"
        class="flex h-full w-9 items-center justify-center text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Collapse sidebar (Ctrl+B)"
        aria-label="Collapse sidebar"
        onclick={() => (cockpit.sidebarCollapsed = true)}
      >
        <Icon name="panel-left" size={14} />
      </button>
    </div>
  </div>

  <!-- Filter well -->
  <div class="px-3 py-2">
    <div
      class="flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2 py-1 focus-within:border-[var(--border-focus)]"
    >
      <Icon name="search" size={12} class="text-[var(--text-muted)]" />
      <input
        type="text"
        bind:value={cockpit.sidebarSearch}
        placeholder="FILTER…"
        aria-label="Search"
        class="mc-well-input mc-mono w-full bg-transparent text-[11px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
      />
      {#if cockpit.sidebarSearch}
        <button
          type="button"
          class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.sidebarSearch = '')}
          aria-label="Clear"
        >
          <Icon name="x" size={11} />
        </button>
      {/if}
    </div>
  </div>

  <!-- Scrollable session tree: Figure-plate sections (CKPT-000) -->
  <div class="flex-1 overflow-y-auto">
    <!-- FIG. 01 — PROJECTS -->
    <section>
      <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-2.5 py-1.5">
        <button
          type="button"
          class="mc-mono flex min-w-0 items-center gap-1 whitespace-nowrap text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.projectsSectionOpen = !cockpit.projectsSectionOpen)}
        >
          <Icon name={cockpit.projectsSectionOpen ? 'chevron-down' : 'chevron-right'} size={10} />
          <span class="font-semibold text-[var(--text-primary)]">FIG. 01</span>
          <span class="text-[var(--text-muted)]">—</span>
          <span>PROJECTS</span>
        </button>

        <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
          <span class="mc-mono text-[9px] tracking-[0.04em] text-[var(--text-muted)]">
            CKPT-000/01
          </span>
          <button
            type="button"
            class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            title="Add project folder"
            aria-label="Add project folder"
            onclick={() => {
              cockpit.projectsSectionOpen = true;
              addingProject = !addingProject;
            }}
          >
            <Icon name="plus" size={11} />
          </button>
        </div>
      </div>

      {#if cockpit.projectsSectionOpen}
        {#if addingProject}
          <form
            onsubmit={submitProject}
            class="border-b border-[var(--line)] bg-[var(--bg-surface)] p-2.5 space-y-1.5"
          >
            <input
              type="text"
              bind:value={newProjName}
              placeholder="PROJECT NAME"
              aria-label="Folder name"
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)]"
            />
            <input
              type="text"
              bind:value={newProjPath}
              placeholder="/PATH/TO/REPO"
              aria-label="Path"
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)] placeholder:text-[var(--text-muted)]"
            />
            <div class="flex justify-end gap-1.5 pt-0.5">
              <button
                type="button"
                class="mc-label rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2 py-1 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                onclick={() => (addingProject = false)}
              >
                CANCEL
              </button>
              <button
                type="submit"
                class="mc-label rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[10px] text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
              >
                ADD
              </button>
            </div>
          </form>
        {/if}

        <div class="py-1">
          {#each cockpit.workspaces as ws (ws.id)}
            {@const isOpen = Boolean(cockpit.expandedProjects[ws.id])}
            {@const projSessions = cockpit.getProjectSessions(ws.id)}
            <div>
              <!-- Project folder row -->
              <div
                class="group flex items-center justify-between gap-1 px-3 py-1.5 text-xs text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <button
                  type="button"
                  class="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                  onclick={() => cockpit.toggleProjectExpanded(ws.id)}
                  title={ws.root_path}
                >
                  <Icon
                    name={isOpen ? 'chevron-down' : 'chevron-right'}
                    size={11}
                    class="text-[var(--text-muted)]"
                  />
                  <Icon name="folder" size={12} class="text-[var(--accent-paper)]" />
                  <span class="nasa-title truncate text-[12.5px] text-[var(--text-primary)]">{ws.name}</span>
                  {#if projSessions.length > 0}
                    <span class="mc-mono text-[10px] text-[var(--text-muted)]">
                      · {projSessions.length}
                    </span>
                  {/if}
                </button>

                <button
                  type="button"
                  class="shrink-0 rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] opacity-0 transition-opacity duration-100 ease-out hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)] group-hover:opacity-100 focus-visible:opacity-100"
                  title="New session in {ws.name}"
                  aria-label="New session in {ws.name}"
                  onclick={() => cockpit.createSession('work', ws.id)}
                >
                  <Icon name="plus" size={12} />
                </button>
              </div>

              <!-- Nested project sessions -->
              {#if isOpen && projSessions.length > 0}
                <div class="ml-4 border-l border-[var(--line-muted)]">
                  {#each projSessions as session (session.id)}
                    {@const isActive =
                      cockpit.activeView === 'chat' && cockpit.activeSessionId === session.id}
                    {@const provider = cockpit.getProvider(session.active_provider)}
                    {@const wfRun = cockpit.getSessionBlockingWorkflowRun(session.id)}
                    <div
                      role="button"
                      tabindex="0"
                      class="group relative flex items-center justify-between gap-1.5 border-l-2 py-1.5 pr-3 pl-2.5 text-left transition-colors duration-100 ease-out {isActive
                        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
                      onclick={() => cockpit.selectSession(session.id)}
                      onkeydown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                          e.preventDefault();
                          cockpit.selectSession(session.id);
                        }
                      }}
                    >
                      {#if editingId === session.id}
                        <!-- svelte-ignore a11y_autofocus -->
                        <input
                          type="text"
                          autofocus
                          bind:value={editTitle}
                          onclick={(e) => e.stopPropagation()}
                          onblur={() => commitRename(session.id)}
                          onkeydown={(e) => {
                            if (e.key === 'Enter') commitRename(session.id);
                            if (e.key === 'Escape') editingId = null;
                          }}
                          class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs text-[var(--text-primary)] outline-none"
                        />
                      {:else}
                        <div class="flex min-w-0 items-center gap-2">
                          <span
                            class="mc-lamp {session.status === 'streaming'
                              ? 'mc-lamp-live animate-pulse-dot'
                              : session.status === 'error'
                                ? 'bg-[var(--accent-red)]'
                                : wfRun?.status === 'awaiting_decision'
                                  ? 'bg-[var(--accent-amber)]'
                                  : wfRun?.status === 'running'
                                    ? 'bg-[var(--accent-paper)]'
                                    : isActive
                                      ? 'bg-[var(--accent-paper)]'
                                      : `prov-dot-${provider?.accent ?? 'gemini'} opacity-60`}"
                          ></span>
                          <span class="truncate text-[12.5px] {isActive ? 'font-medium' : ''}">
                            {session.title}
                          </span>
                        </div>
                        <div class="flex shrink-0 items-center gap-1.5">
                          {#if wfRun?.status === 'awaiting_decision'}
                            <span
                              class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-1 py-0 text-[9.5px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-amber-badge)]"
                              title="Awaiting human gate decision"
                            >
                              GATE
                            </span>
                          {:else if wfRun?.status === 'running'}
                            <span
                              class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] px-1 py-0 text-[9.5px] font-semibold uppercase tracking-[0.06em] text-[var(--accent-paper)]"
                              title="Workflow running"
                            >
                              CHAIN
                            </span>
                          {/if}
                          <span class="mc-mono text-[10px] text-[var(--text-muted)] group-hover:hidden group-focus-within:hidden">
                            {formatRelativeTime(session.updated_at)}
                          </span>
                          <div class="hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
                            <button
                              type="button"
                              class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]"
                              title="Rename"
                              aria-label="Rename session"
                              onclick={(e) => startRename(session, e)}
                            >
                              <Icon name="edit" size={11} />
                            </button>
                            <button
                              type="button"
                              class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--accent-red)]"
                              title="Delete"
                              aria-label="Delete session"
                              onclick={(e) => {
                                e.stopPropagation();
                                cockpit.deleteSession(session.id);
                              }}
                            >
                              <Icon name="trash" size={11} />
                            </button>
                          </div>
                        </div>
                      {/if}
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <!-- FIG. 02 — CHATS -->
    <section>
      <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-2.5 py-1.5">
        <button
          type="button"
          class="mc-mono flex min-w-0 items-center gap-1 whitespace-nowrap text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.chatsSectionOpen = !cockpit.chatsSectionOpen)}
        >
          <Icon name={cockpit.chatsSectionOpen ? 'chevron-down' : 'chevron-right'} size={10} />
          <span class="font-semibold text-[var(--text-primary)]">FIG. 02</span>
          <span class="text-[var(--text-muted)]">—</span>
          <span>CHATS</span>
        </button>

        <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
          <span class="mc-mono text-[9px] tracking-[0.04em] text-[var(--text-muted)]">
            CKPT-000/02
          </span>
          <button
            type="button"
            class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            title="New chat (Ctrl+N)"
            aria-label="New chat"
            onclick={() => cockpit.createSession('chat')}
          >
            <Icon name="plus" size={11} />
          </button>
        </div>
      </div>

      {#if cockpit.chatsSectionOpen}
        <div class="py-1">
          {#each cockpit.unattachedChats as session (session.id)}
            {@const isActive =
              cockpit.activeView === 'chat' && cockpit.activeSessionId === session.id}
            {@const provider = cockpit.getProvider(session.active_provider)}
            <div
              role="button"
              tabindex="0"
              class="group relative flex items-center justify-between gap-1.5 border-l-2 py-1.5 pr-3 pl-3 text-left transition-colors duration-100 ease-out {isActive
                ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
              onclick={() => cockpit.selectSession(session.id)}
              onkeydown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  cockpit.selectSession(session.id);
                }
              }}
            >
              {#if editingId === session.id}
                <!-- svelte-ignore a11y_autofocus -->
                <input
                  type="text"
                  autofocus
                  bind:value={editTitle}
                  onclick={(e) => e.stopPropagation()}
                  onblur={() => commitRename(session.id)}
                  onkeydown={(e) => {
                    if (e.key === 'Enter') commitRename(session.id);
                    if (e.key === 'Escape') editingId = null;
                  }}
                  class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs text-[var(--text-primary)] outline-none"
                />
              {:else}
                <div class="flex min-w-0 items-center gap-2">
                  <span
                    class="mc-lamp {session.status === 'streaming'
                      ? 'mc-lamp-live animate-pulse-dot'
                      : session.status === 'error'
                        ? 'bg-[var(--accent-red)]'
                        : isActive
                          ? 'bg-[var(--accent-paper)]'
                          : `prov-dot-${provider?.accent ?? 'gemini'} opacity-60`}"
                  ></span>
                  <span class="truncate text-[12.5px] {isActive ? 'font-medium' : ''}">
                    {session.title}
                  </span>
                </div>

                <div class="flex shrink-0 items-center gap-0.5">
                  <span class="mc-mono text-[10px] text-[var(--text-muted)] group-hover:hidden group-focus-within:hidden">
                    {formatRelativeTime(session.updated_at)}
                  </span>
                  <div class="hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]"
                      title="Rename"
                      aria-label="Rename chat"
                      onclick={(e) => startRename(session, e)}
                    >
                      <Icon name="edit" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--accent-red)]"
                      title="Delete"
                      aria-label="Delete chat"
                      onclick={(e) => {
                        e.stopPropagation();
                        cockpit.deleteSession(session.id);
                      }}
                    >
                      <Icon name="trash" size={11} />
                    </button>
                  </div>
                </div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>

  <!-- FIG. 03 — QUOTAS -->
  <div>
    <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-2.5 py-1.5">
      <button
        type="button"
        class="mc-mono flex min-w-0 items-center gap-1 whitespace-nowrap text-[9.5px] uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.limitsSectionOpen = !cockpit.limitsSectionOpen)}
      >
        <Icon name={cockpit.limitsSectionOpen ? 'chevron-down' : 'chevron-right'} size={10} />
        <span class="font-semibold text-[var(--text-primary)]">FIG. 03</span>
        <span class="text-[var(--text-muted)]">—</span>
        <span>QUOTAS</span>
      </button>
      <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
        <span class="mc-mono text-[9px] tracking-[0.04em] text-[var(--text-muted)]">CKPT-000/03</span>
        <button
          type="button"
          class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Refresh usage limits"
          aria-label="Refresh usage limits"
          disabled={cockpit.checkingQuotas}
          onclick={() => cockpit.refreshQuotas()}
        >
          <Icon name="refresh" size={11} class={cockpit.checkingQuotas ? 'animate-spin' : ''} />
        </button>
      </div>
    </div>

    {#if cockpit.limitsSectionOpen}
      <button
        type="button"
        class="w-full space-y-2 px-3 py-2 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
        onclick={() => (cockpit.activeView = 'usage')}
        title="Open Usage & Limits"
      >
        {#if !hasLimitData}
          <p class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
            FIG. 00 — NO SIGNAL · NO QUOTA DATA
          </p>
        {/if}
        {#each cockpit.quotas as quota (quota.provider_id)}
          {@const prov = cockpit.getProvider(quota.provider_id)}
          <div class="space-y-1">
            <div class="flex items-center justify-between text-[11px]">
              <span class="mc-mono flex items-center gap-1.5 uppercase font-medium text-[var(--text-secondary)]">
                <span class="mc-lamp prov-dot-{prov?.accent ?? 'gemini'}"></span>
                <span>{quota.provider_name}</span>
              </span>
              {#if hasLimitData}
                <span class="mc-mono flex items-center gap-1 text-[10px] text-[var(--text-muted)]">
                  <span>5H {shortWindowValue(quota.windows[0])}</span>
                  <span>·</span>
                  <span>W {shortWindowValue(quota.windows[1])}</span>
                  <span>·</span>
                  <span>M {shortWindowValue(quota.windows[2])}</span>
                </span>
              {/if}
            </div>
            {#if hasLimitData}
              <div class="grid grid-cols-3 gap-1">
                {#each quota.windows as w (w.kind)}
                  <div class="h-[3px] overflow-hidden bg-[var(--track-bg)]">
                    <div
                      class="h-full transition-all duration-100 ease-out {quotaBarColor(w.used_percent)}"
                      style="width: {w.used_percent !== null ? Math.max(4, w.used_percent) : 0}%;"
                    ></div>
                  </div>
                {/each}
              </div>
            {/if}
          </div>
        {/each}
      </button>
    {/if}
  </div>

  <!-- Console footer navigation (1px ruled cells) -->
  <nav
    class="border-t border-[var(--border-strong)] divide-y divide-[var(--line)]"
    aria-label="Primary navigation"
  >
    <button
      type="button"
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {cockpit.activeView === 'usage'
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => (cockpit.activeView = 'usage')}
    >
      <span class="mc-label flex items-center gap-2">
        <Icon name="bar-chart" size={13} />
        <span>USAGE</span>
      </span>
      <span class="mc-mono text-[10px] text-[var(--text-muted)]">
        {cockpit.usageEvents.length} · CKPT-002
      </span>
    </button>

    <button
      type="button"
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {cockpit.activeView === 'providers'
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => (cockpit.activeView = 'providers')}
    >
      <span class="mc-label flex items-center gap-2">
        <Icon name="cpu" size={13} />
        <span>PROVIDERS</span>
      </span>
      <span class="mc-mono flex items-center gap-1.5 text-[10px] text-[var(--text-muted)]">
        <span
          class="mc-lamp {cockpit.healthyProviderCount > 0
            ? 'bg-[var(--accent-green)]'
            : 'bg-[var(--accent-amber)]'}"
        ></span>
        <span>{cockpit.healthyProviderCount}/{cockpit.providers.length} · CKPT-003</span>
      </span>
    </button>

    <div class="flex items-stretch divide-x divide-[var(--line)]">
      <button
        type="button"
        class="mc-label flex flex-1 items-center gap-2 border-l-2 border-l-transparent px-3 py-2 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.settingsOpen = true)}
      >
        <Icon name="settings" size={13} />
        <span>SETTINGS</span>
      </button>
      <button
        type="button"
        class="mc-label flex items-center gap-1.5 px-3 py-2 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Toggle dark / manual print theme"
        aria-label="Toggle theme"
        onclick={() => cockpit.toggleThemeQuick()}
      >
        <Icon name={cockpit.theme === 'light' ? 'moon' : 'sun'} size={12} />
        <span class="text-[10px]">{cockpit.theme === 'light' ? 'DARK' : 'MANUAL'}</span>
      </button>
    </div>
  </nav>
</aside>
