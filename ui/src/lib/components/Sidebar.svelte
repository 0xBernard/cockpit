<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { QuotaWindow, Session } from '$lib/types/cockpit';
  import { formatRelativeTime } from '$lib/utils/format';
  import Icon from './Icon.svelte';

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
  class="flex h-full w-[264px] shrink-0 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-sidebar)] select-none"
  aria-label="Sidebar"
>
  <!-- Top brand + actions -->
  <div class="flex h-[50px] shrink-0 items-center justify-between px-3">
    <button
      type="button"
      class="flex items-center gap-2 rounded-md px-1 py-0.5 text-left hover:bg-[var(--bg-hover)]"
      onclick={() => (cockpit.activeView = 'chat')}
    >
      <span
        class="flex h-6 w-6 items-center justify-center rounded-md border border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--accent-blue)]"
      >
        <Icon name="layers" size={14} />
      </span>
      <span class="text-[0.92rem] font-semibold tracking-tight text-[var(--text-primary)]">
        Cockpit
      </span>
    </button>

    <div class="flex items-center gap-0.5">
      <button
        type="button"
        class="rounded-md p-1.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Command Palette (Ctrl+K)"
        onclick={() => (cockpit.commandPaletteOpen = true)}
      >
        <Icon name="command" size={14} />
      </button>
      <button
        type="button"
        class="rounded-md p-1.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Collapse sidebar (Ctrl+B)"
        onclick={() => (cockpit.sidebarCollapsed = true)}
      >
        <Icon name="panel-left" size={15} />
      </button>
    </div>
  </div>

  <!-- Search -->
  <div class="px-2.5 pb-2">
    <div
      class="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5"
    >
      <Icon name="search" size={13} class="text-[var(--text-muted)]" />
      <input
        type="text"
        bind:value={cockpit.sidebarSearch}
        placeholder="Search…"
        aria-label="Search"
        class="w-full bg-transparent text-xs text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
      />
      {#if cockpit.sidebarSearch}
        <button
          type="button"
          class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.sidebarSearch = '')}
          aria-label="Clear"
        >
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
  </div>

  <!-- Scrollable tree: Projects (collapsible folders) + Unattached Chats -->
  <div class="flex-1 space-y-3 overflow-y-auto px-2 pb-3">
    <!-- PROJECTS SECTION -->
    <section>
      <div class="flex items-center justify-between px-1.5 py-1">
        <button
          type="button"
          class="flex items-center gap-1 text-[0.68rem] font-semibold uppercase tracking-wider text-[var(--text-muted)] hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.projectsSectionOpen = !cockpit.projectsSectionOpen)}
        >
          <Icon name={cockpit.projectsSectionOpen ? 'chevron-down' : 'chevron-right'} size={12} />
          <span>Projects</span>
        </button>

        <button
          type="button"
          class="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Add project folder"
          aria-label="Add project folder"
          onclick={() => {
            cockpit.projectsSectionOpen = true;
            addingProject = !addingProject;
          }}
        >
          <Icon name="plus" size={13} />
        </button>
      </div>

      {#if cockpit.projectsSectionOpen}
        {#if addingProject}
          <form
            onsubmit={submitProject}
            class="mx-1 mb-2 space-y-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2"
          >
            <input
              type="text"
              bind:value={newProjName}
              placeholder="Folder name"
              class="w-full rounded border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2 py-1 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
            <input
              type="text"
              bind:value={newProjPath}
              placeholder={cockpit.daemonMode === 'remote' ? 'Absolute path on the dev box' : 'Path'}
              class="font-mono-code w-full rounded border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2 py-1 text-[0.7rem] text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
            <div class="flex justify-end gap-1">
              <button
                type="button"
                class="rounded px-2 py-1 text-[0.7rem] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                onclick={() => (addingProject = false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                class="rounded bg-[var(--accent-blue)] px-2 py-1 text-[0.7rem] font-medium text-white"
              >
                Add
              </button>
            </div>
          </form>
        {/if}

        <div class="space-y-0.5">
          {#each cockpit.workspaces as ws (ws.id)}
            {@const isOpen = Boolean(cockpit.expandedProjects[ws.id])}
            {@const projSessions = cockpit.getProjectSessions(ws.id)}
            <div>
              <!-- Collapsible project folder row -->
              <div
                class="group flex items-center justify-between gap-1 rounded-lg px-1.5 py-1.5 text-xs text-[var(--text-secondary)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <button
                  type="button"
                  class="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                  onclick={() => cockpit.toggleProjectExpanded(ws.id)}
                  title={ws.root_path}
                >
                  <Icon
                    name={isOpen ? 'chevron-down' : 'chevron-right'}
                    size={12}
                    class="text-[var(--text-muted)]"
                  />
                  <Icon name="folder" size={13} class="text-[var(--accent-blue)]" />
                  <span class="truncate font-medium">{ws.name}</span>
                  {#if projSessions.length > 0}
                    <span class="tabular-nums text-[0.65rem] text-[var(--text-muted)]">
                      {projSessions.length}
                    </span>
                  {/if}
                </button>

                <button
                  type="button"
                  class="shrink-0 rounded p-0.5 text-[var(--text-muted)] opacity-0 transition hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)] group-hover:opacity-100 focus-visible:opacity-100"
                  title="New session in {ws.name}"
                  onclick={() => cockpit.createSession('work', ws.id)}
                >
                  <Icon name="plus" size={12} />
                </button>
              </div>

              <!-- Nested project sessions -->
              {#if isOpen && projSessions.length > 0}
                <div class="ml-3.5 mt-0.5 space-y-0.5 border-l border-[var(--border-subtle)] pl-2">
                  {#each projSessions as session (session.id)}
                    {@const isActive =
                      cockpit.activeView === 'chat' && cockpit.activeSessionId === session.id}
                    {@const provider = cockpit.getProvider(session.active_provider)}
                    {@const wfRun = cockpit.getSessionBlockingWorkflowRun(session.id)}
                    <div
                      role="button"
                      tabindex="0"
                      class="group relative flex items-center justify-between gap-1.5 rounded-md px-2 py-1.5 text-left transition {isActive
                        ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                        : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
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
                          class="w-full rounded border border-[var(--border-focus)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs text-[var(--text-primary)] outline-none"
                        />
                      {:else}
                        <div class="flex min-w-0 items-center gap-1.5">
                          <span
                            class="h-1.5 w-1.5 shrink-0 rounded-full prov-dot-{provider?.accent ?? 'gemini'} {session.status ===
                            'streaming'
                              ? 'animate-pulse-dot'
                              : ''}"
                          ></span>
                          <span class="truncate text-xs">{session.title}</span>
                        </div>
                        <div class="flex shrink-0 items-center gap-1">
                          {#if wfRun?.status === 'awaiting_decision'}
                            <span
                              class="rounded border border-[var(--accent-amber)]/40 bg-[var(--accent-amber-soft)] px-1.5 py-[1px] text-[0.6rem] font-semibold text-[var(--accent-amber)]"
                              title="Awaiting human gate decision"
                            >
                              Gate
                            </span>
                          {:else if wfRun?.status === 'running'}
                            <span
                              class="rounded border border-[var(--accent-blue)]/40 bg-[var(--accent-blue-soft)] px-1.5 py-[1px] text-[0.6rem] font-semibold text-[var(--accent-blue)]"
                              title="Workflow running"
                            >
                              Chain
                            </span>
                          {/if}
                          <span class="tabular-nums text-[0.64rem] text-[var(--text-muted)] group-hover:hidden group-focus-within:hidden">
                            {formatRelativeTime(session.updated_at)}
                          </span>
                          <div class="hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
                            <button
                              type="button"
                              class="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]"
                              title="Rename"
                              onclick={(e) => startRename(session, e)}
                            >
                              <Icon name="edit" size={11} />
                            </button>
                            <button
                              type="button"
                              class="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--accent-red)]"
                              title="Delete"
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

    <!-- UNATTACHED CHATS SECTION -->
    <section>
      <div class="flex items-center justify-between px-1.5 py-1">
        <button
          type="button"
          class="flex items-center gap-1 text-[0.68rem] font-semibold uppercase tracking-wider text-[var(--text-muted)] hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.chatsSectionOpen = !cockpit.chatsSectionOpen)}
        >
          <Icon name={cockpit.chatsSectionOpen ? 'chevron-down' : 'chevron-right'} size={12} />
          <span>Chats</span>
        </button>

        <button
          type="button"
          class="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="New chat (Ctrl+N)"
          aria-label="New chat"
          onclick={() => cockpit.createSession('chat')}
        >
          <Icon name="plus" size={13} />
        </button>
      </div>

      {#if cockpit.chatsSectionOpen}
        <div class="space-y-0.5">
          {#each cockpit.unattachedChats as session (session.id)}
            {@const isActive =
              cockpit.activeView === 'chat' && cockpit.activeSessionId === session.id}
            {@const provider = cockpit.getProvider(session.active_provider)}
            <div
              role="button"
              tabindex="0"
              class="group relative flex items-center justify-between gap-1.5 rounded-lg px-2 py-1.5 text-left transition {isActive
                ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
                : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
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
                  class="w-full rounded border border-[var(--border-focus)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs text-[var(--text-primary)] outline-none"
                />
              {:else}
                <div class="flex min-w-0 items-center gap-1.5">
                  <span
                    class="h-1.5 w-1.5 shrink-0 rounded-full prov-dot-{provider?.accent ?? 'gemini'} {session.status ===
                    'streaming'
                      ? 'animate-pulse-dot'
                      : ''}"
                  ></span>
                  <span class="truncate text-xs">{session.title}</span>
                </div>

                <div class="flex shrink-0 items-center gap-0.5">
                  <span class="tabular-nums text-[0.64rem] text-[var(--text-muted)] group-hover:hidden group-focus-within:hidden">
                    {formatRelativeTime(session.updated_at)}
                  </span>
                  <div class="hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
                    <button
                      type="button"
                      class="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]"
                      title="Rename"
                      onclick={(e) => startRename(session, e)}
                    >
                      <Icon name="edit" size={11} />
                    </button>
                    <button
                      type="button"
                      class="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--accent-red)]"
                      title="Delete"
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

  <!-- At-a-glance Usage Limits (5h / Weekly / Monthly) -->
  <div class="border-t border-[var(--border-subtle)] px-2.5 py-2">
    <div class="mb-1 flex items-center justify-between">
      <button
        type="button"
        class="flex items-center gap-1 text-[0.66rem] font-semibold uppercase tracking-wider text-[var(--text-muted)] hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.limitsSectionOpen = !cockpit.limitsSectionOpen)}
      >
        <Icon name={cockpit.limitsSectionOpen ? 'chevron-down' : 'chevron-right'} size={11} />
        <span>Usage Limits</span>
      </button>
      <button
        type="button"
        class="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Refresh usage limits"
        disabled={cockpit.checkingQuotas}
        onclick={() => cockpit.refreshQuotas()}
      >
        <Icon name="refresh" size={11} class={cockpit.checkingQuotas ? 'animate-spin' : ''} />
      </button>
    </div>

    {#if cockpit.limitsSectionOpen}
      <button
        type="button"
        class="w-full space-y-1.5 rounded-lg p-1 text-left transition hover:bg-[var(--bg-hover)]"
        onclick={() => (cockpit.activeView = 'usage')}
        title="Open Usage & Limits"
      >
        {#if !hasLimitData}
          <p class="text-[0.66rem] text-[var(--text-muted)]">No limit data yet</p>
        {/if}
        {#each cockpit.quotas as quota (quota.provider_id)}
          {@const prov = cockpit.getProvider(quota.provider_id)}
          <div class="space-y-0.5">
            <div class="flex items-center justify-between text-[0.66rem]">
              <span class="flex items-center gap-1.5 font-medium text-[var(--text-secondary)]">
                <span class="h-1.5 w-1.5 rounded-full prov-dot-{prov?.accent ?? 'gemini'}"></span>
                <span>{quota.provider_name}</span>
              </span>
              {#if hasLimitData}
                <span class="tabular-nums flex items-center gap-1.5 text-[0.62rem] text-[var(--text-muted)]">
                  <span>5h {shortWindowValue(quota.windows[0])}</span>
                  <span>W {shortWindowValue(quota.windows[1])}</span>
                  <span>M {shortWindowValue(quota.windows[2])}</span>
                </span>
              {/if}
            </div>
            {#if hasLimitData}
              <div class="grid grid-cols-3 gap-1">
                {#each quota.windows as w (w.kind)}
                  <div class="h-1 overflow-hidden rounded-full bg-[var(--bg-hover)]">
                    <div
                      class="h-full rounded-full transition-all {quotaBarColor(w.used_percent)}"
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

  <!-- Footer nav -->
  <nav
    class="border-t border-[var(--border-subtle)] p-2"
    aria-label="Primary navigation"
  >
    <div class="space-y-0.5">
      <button
        type="button"
        class="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-xs font-medium transition {cockpit.activeView === 'usage'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.activeView = 'usage')}
      >
        <span class="flex items-center gap-2">
          <Icon name="bar-chart" size={14} />
          <span>Usage</span>
        </span>
      </button>

      <button
        type="button"
        class="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-xs font-medium transition {cockpit.activeView === 'providers'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => (cockpit.activeView = 'providers')}
      >
        <span class="flex items-center gap-2">
          <Icon name="cpu" size={14} />
          <span>Providers</span>
        </span>
        <span class="flex items-center gap-1 text-[0.68rem] text-[var(--text-muted)]">
          <span
            class="h-1.5 w-1.5 rounded-full {cockpit.healthyProviderCount > 0
              ? 'bg-[var(--accent-green)]'
              : 'bg-[var(--accent-amber)]'}"
          ></span>
          <span class="tabular-nums">
            {cockpit.healthyProviderCount}/{cockpit.providers.length}
          </span>
        </span>
      </button>

      <div class="flex items-center gap-1 pt-0.5">
        <button
          type="button"
          class="flex flex-1 items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.settingsOpen = true)}
        >
          <Icon name="settings" size={14} />
          <span>Settings</span>
        </button>
        <button
          type="button"
          class="rounded-lg p-1.5 text-[var(--text-secondary)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Theme"
          onclick={() => cockpit.toggleThemeQuick()}
        >
          <Icon name={cockpit.theme === 'light' ? 'moon' : 'sun'} size={14} />
        </button>
      </div>
    </div>
  </nav>
</aside>
