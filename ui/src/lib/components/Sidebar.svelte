<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { QuotaWindow, Session } from '$lib/types/cockpit';
  import { formatRelativeTime, formatTokens, formatUsd } from '$lib/utils/format';
  import UpdateButton from './UpdateButton.svelte';
  import Icon from './Icon.svelte';
  import { needsAttention } from './workflows/runTimeline';
  import WormWordmark from './WormWordmark.svelte';

  let addingProject = $state(false);
  let newProjName = $state('');
  let newProjPath = $state('');
  let editingId = $state<string | null>(null);
  let editTitle = $state('');

  let todayStartMs = $derived(
    new Date(new Date().getFullYear(), new Date().getMonth(), new Date().getDate()).getTime()
  );

  let sidebarUsageSummary = $derived.by(() => {
    let turns = 0;
    let totalTokens = 0;
    let paygSpend = 0;
    let hasPaygSpend = false;

    for (const p of cockpit.providers) {
      const s = cockpit.getProviderUsageSummary(p.id, todayStartMs);
      turns += s.turns;
      totalTokens += s.totalTokens;
      if (s.billingMode === 'payg' && s.estimatedSpendUsd !== null) {
        paygSpend += s.estimatedSpendUsd;
        hasPaygSpend = true;
      }
    }
    return {
      turns,
      totalTokens,
      paygSpend: hasPaygSpend ? paygSpend : null
    };
  });

  function creditsBarColor(remainingPct: number | null): string {
    if (remainingPct === null) return 'bg-[var(--border-strong)]';
    if (remainingPct <= 10) return 'bg-[var(--accent-red)]';
    if (remainingPct <= 25) return 'bg-[var(--accent-amber)]';
    return 'bg-[var(--accent-green)]';
  }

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
  <div class="px-3 py-2.5">
    <div
      class="flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2.5 py-1.5 focus-within:border-[var(--border-focus)]"
    >
      <Icon name="search" size={13} class="text-[var(--text-muted)]" />
      <input
        type="text"
        bind:value={cockpit.sidebarSearch}
        aria-label="Search"
        class="mc-well-input w-full bg-transparent text-[12.5px] text-[var(--text-primary)] outline-none"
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

  <!-- Scrollable session tree -->
  <div class="flex-1 overflow-y-auto">
    <!-- Projects -->
    <section>
      <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-3 py-1.5">
        <button
          type="button"
          class="flex min-w-0 items-center gap-1.5 whitespace-nowrap text-[11px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.projectsSectionOpen = !cockpit.projectsSectionOpen)}
        >
          <Icon name={cockpit.projectsSectionOpen ? 'chevron-down' : 'chevron-right'} size={11} />
          <span>Projects</span>
        </button>

        <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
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
            <Icon name="plus" size={12} />
          </button>
        </div>
      </div>

      {#if cockpit.projectsSectionOpen}
        {#if addingProject}
          <form
            onsubmit={submitProject}
            class="border-b border-[var(--line)] bg-[var(--bg-surface)] p-2.5 space-y-1.5"
          >
            <label for="project-name" class="text-xs">Project name</label>
            <input id="project-name"
              type="text"
              bind:value={newProjName}
              class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            />
            <label for="project-path" class="text-xs">{cockpit.daemonMode === 'remote' ? 'Remote path' : 'Path'}</label>
            <input id="project-path"
              type="text"
              bind:value={newProjPath}
              class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
            />
            <div class="flex justify-end gap-1.5 pt-0.5">
              <button
                type="button"
                class="rounded-[var(--radius-ctrl)] border border-[var(--line)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                onclick={() => (addingProject = false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                class="rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--btn-primary-text)] hover:bg-[var(--btn-primary-hover)]"
              >
                Add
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
                          {#if cockpit.toolApprovals.some(p => p.session_id === session.id)}
                            <span class="mc-mono text-[10px] text-[var(--accent-amber-badge)]">APPROVE</span>
                          {:else if wfRun?.status === 'awaiting_decision'}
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

    <!-- Chats -->
    <section>
      <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-3 py-1.5">
        <button
          type="button"
          class="flex min-w-0 items-center gap-1.5 whitespace-nowrap text-[11px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
          onclick={() => (cockpit.chatsSectionOpen = !cockpit.chatsSectionOpen)}
        >
          <Icon name={cockpit.chatsSectionOpen ? 'chevron-down' : 'chevron-right'} size={11} />
          <span>Chats</span>
        </button>

        <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
          <button
            type="button"
            class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            title="New chat (Ctrl+N)"
            aria-label="New chat"
            onclick={() => cockpit.createSession('chat')}
          >
            <Icon name="plus" size={12} />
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

  <!-- Usage & Quotas -->
  <div>
    <div class="flex items-center justify-between gap-1 border-t border-b border-[var(--rule-major)] bg-[var(--bg-surface)] px-3 py-1.5">
      <button
        type="button"
        class="flex min-w-0 items-center gap-1.5 whitespace-nowrap text-[11px] font-semibold uppercase tracking-[0.06em] text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.limitsSectionOpen = !cockpit.limitsSectionOpen)}
      >
        <Icon name={cockpit.limitsSectionOpen ? 'chevron-down' : 'chevron-right'} size={11} />
        <span>Usage &amp; Quotas</span>
      </button>
      <div class="flex shrink-0 items-center gap-1 whitespace-nowrap">
        <button
          type="button"
          class="rounded-[var(--radius-ctrl)] p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Refresh quotas & credits"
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
        class="w-full space-y-2 px-3 py-2.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
        onclick={() => (cockpit.usagePopoverOpen = !cockpit.usagePopoverOpen)}
        title="Open usage & credits popover"
      >
        <div class="mc-mono flex items-center justify-between border-b border-[var(--line-muted)] pb-1.5 text-[10.5px] text-[var(--text-muted)]">
          <span>Today · {sidebarUsageSummary.turns}T · {formatTokens(sidebarUsageSummary.totalTokens)}</span>
          {#if sidebarUsageSummary.paygSpend !== null}
            <span class="font-semibold text-[var(--text-primary)]">
              {formatUsd(sidebarUsageSummary.paygSpend)}
            </span>
          {/if}
        </div>

        {#each cockpit.providers.filter((p) => p.enabled) as prov (prov.id)}
          {@const summary = cockpit.getProviderUsageSummary(prov.id)}
          {@const quota = summary.quota}
          {@const hasSubLimits = Boolean(
            quota?.windows.some((w) => w.used_percent !== null || w.used_label || w.limit_label)
          )}
          <div class="space-y-1">
            <div class="flex items-center justify-between gap-2 text-[12px]">
              <span class="flex min-w-0 items-center gap-2 font-medium text-[var(--text-secondary)]">
                <span class="mc-lamp prov-dot-{prov.accent}"></span>
                <span class="truncate">{prov.name}</span>
              </span>

              {#if summary.billingMode === 'payg'}
                <span class="mc-mono shrink-0 text-[10.5px] text-[var(--text-muted)]">
                  {#if summary.creditsRemainingUsd !== null}
                    <span class="text-[var(--text-primary)]">{formatUsd(summary.creditsRemainingUsd)}</span>
                    <span> left</span>
                  {:else if summary.spendUsd !== null}
                    <span class="text-[var(--text-primary)]">{formatUsd(summary.spendUsd)}</span>
                  {:else}
                    <span>{summary.turns}T · {formatTokens(summary.totalTokens)}</span>
                  {/if}
                </span>
              {:else if summary.billingMode === 'subscription' && quota && hasSubLimits}
                <span class="mc-mono flex shrink-0 items-center gap-1 text-[10.5px] text-[var(--text-muted)]">
                  {#each quota.windows.filter(w => w.used_percent != null || w.used_label).slice(0, 2) as w}
                    <span>{w.label.split(' · ').at(-1)} {shortWindowValue(w)}</span>
                  {/each}
                </span>
              {:else if summary.billingMode === 'local'}
                <span class="mc-mono shrink-0 text-[10.5px] text-[var(--text-muted)]">
                  {summary.turns > 0 ? `${summary.turns}T · ${formatTokens(summary.totalTokens)}` : 'Local'}
                </span>
              {:else}
                <span class="mc-mono shrink-0 text-[10.5px] text-[var(--text-muted)]">
                  {summary.turns > 0 ? `${summary.turns}T · ${formatTokens(summary.totalTokens)}` : '—'}
                </span>
              {/if}
            </div>

            {#if summary.billingMode === 'subscription' && (quota?.credits_remaining_usd != null || quota?.credit_units != null)}
              <div class="mc-mono text-[10px] text-[var(--text-muted)]">
                {quota?.credits_remaining_usd != null ? formatUsd(quota.credits_remaining_usd) + ' prepaid' : quota?.credit_units + ' credits left'}
              </div>
            {/if}
            {#if summary.billingMode === 'payg' && summary.remainingPercent !== null}
              <div class="h-[3px] overflow-hidden bg-[var(--track-bg)]">
                <div
                  class="h-full transition-all duration-100 ease-out {creditsBarColor(summary.remainingPercent)}"
                  style="width: {summary.remainingPercent}%;"
                ></div>
              </div>
            {:else if summary.billingMode === 'subscription' && quota && hasSubLimits}
              <div class="grid grid-cols-3 gap-1">
                {#each quota.windows.filter(w => w.used_percent != null).slice(0, 3) as w}
                  <div class="h-[3px] overflow-hidden bg-[var(--track-bg)]">
                    <div
                      class="h-full transition-all duration-100 ease-out {quotaBarColor(w.used_percent)}"
                      style="width: {w.used_percent !== null ? w.used_percent : 0}%;"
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
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {cockpit.activeView === 'usage' || cockpit.usagePopoverOpen
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => {
        if (cockpit.activeView === 'usage') {
          cockpit.activeView = 'chat';
        } else {
          cockpit.usagePopoverOpen = !cockpit.usagePopoverOpen;
        }
      }}
    >
      <span class="ui-label flex items-center gap-2">
        <Icon name="bar-chart" size={14} />
        <span>Usage</span>
      </span>
      <span class="mc-mono text-[11px] text-[var(--text-muted)]">
        {cockpit.usageEvents.length}
      </span>
    </button>

    <button
      type="button"
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {cockpit.activeView === 'workflows'
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => {
        cockpit.usagePopoverOpen = false;
        if (cockpit.activeView === 'workflows') {
          cockpit.activeView = 'chat';
        } else {
          cockpit.openWorkflowEditor();
        }
      }}
    >
      <span class="ui-label flex items-center gap-2">
        <Icon name="layers" size={14} />
        <span>Workflows</span>
      </span>
      <span class="mc-mono text-[11px] text-[var(--text-muted)]">
        {cockpit.workflows.length}
      </span>
    </button>

    <button
      type="button"
      aria-current={cockpit.activeView === 'runs' ? 'page' : undefined}
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors {cockpit.activeView === 'runs'
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => cockpit.openWorkflowRuns()}
    >
      <span class="ui-label flex items-center gap-2">
        <Icon name="activity" size={14} />
        Workflow runs
      </span>
      <span class="mc-mono flex items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
        {#if cockpit.workflowRuns.some((r) => needsAttention(r.status))}
          <span class="mc-lamp bg-[var(--accent-amber)]" title="Needs attention"></span>
        {:else if cockpit.workflowRuns.some((r) => r.status === 'running')}
          <span class="mc-lamp bg-[var(--accent-green)]" title="Running"></span>
        {/if}
        {cockpit.workflowRuns.length}
      </span>
    </button>

    <button
      type="button"
      class="flex w-full items-center justify-between border-l-2 px-3 py-2 text-left transition-colors duration-100 ease-out {cockpit.activeView === 'providers'
        ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
        : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
      onclick={() => {
        cockpit.usagePopoverOpen = false;
        cockpit.activeView = cockpit.activeView === 'providers' ? 'chat' : 'providers';
      }}
    >
      <span class="ui-label flex items-center gap-2">
        <Icon name="cpu" size={14} />
        <span>Providers</span>
      </span>
      <span class="mc-mono flex items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
        <span
          class="mc-lamp {cockpit.healthyProviderCount > 0
            ? 'bg-[var(--accent-green)]'
            : 'bg-[var(--accent-amber)]'}"
        ></span>
        <span>{cockpit.healthyProviderCount}/{cockpit.providers.length}</span>
      </span>
    </button>

    <UpdateButton />

    <div class="flex items-stretch divide-x divide-[var(--line)]">
      <button
        type="button"
        class="ui-label flex flex-1 items-center gap-2 border-l-2 border-l-transparent px-3 py-2 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.settingsOpen = true)}
      >
        <Icon name="settings" size={14} />
        <span>Settings</span>
      </button>
      <button
        type="button"
        class="ui-label flex items-center gap-1.5 px-3 py-2 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Toggle dark / manual print theme"
        aria-label="Toggle theme"
        onclick={() => cockpit.toggleThemeQuick()}
      >
        <Icon name={cockpit.theme === 'light' ? 'moon' : 'sun'} size={13} />
        <span class="text-[12px]">{cockpit.theme === 'light' ? 'Dark' : 'Manual'}</span>
      </button>
    </div>
  </nav>
</aside>
