<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';
  import Whiteboard from './Whiteboard.svelte';

  let editingTitle = $state(false);
  let draftTitle = $state('');

  let activeGate = $derived(cockpit.activeAwaitingGate);
  let activeRun = $derived(cockpit.activeWorkflowRun);

  let activeAlertState = $derived.by(() => {
    if (cockpit.activeSession.status === 'error') {
      return { label: 'FAULT', tone: 'red' as const };
    }
    if (activeGate) {
      return { label: 'GATE', tone: 'amber' as const };
    }
    if (cockpit.activeSession.status === 'streaming') {
      return { label: 'ACTIVE', tone: 'live' as const };
    }
    if (activeRun?.status === 'running') {
      return { label: 'CHAIN', tone: 'cyan' as const };
    }
    return null;
  });

  function beginTitleEdit() {
    draftTitle = cockpit.activeSession.title;
    editingTitle = true;
  }

  function saveTitleEdit() {
    if (draftTitle.trim()) {
      cockpit.renameSession(cockpit.activeSession.id, draftTitle);
    }
    editingTitle = false;
  }
</script>

<header
  class="grid h-11 shrink-0 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-stretch border-b border-[var(--border-strong)] bg-[var(--bg-sidebar)]"
>
  <!-- Left: Sidebar expand (when collapsed) + session title & workspace -->
  <div class="flex min-w-0 items-stretch">
    {#if cockpit.sidebarCollapsed}
      <button
        type="button"
        class="flex h-full shrink-0 items-center justify-center border-r border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Expand sidebar (Ctrl+B)"
        aria-label="Expand sidebar"
        onclick={() => (cockpit.sidebarCollapsed = false)}
      >
        <Icon name="panel-left" size={15} />
      </button>

      <div class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-3 sm:flex">
        <WormWordmark width={68} class="text-[var(--nasa-red)]" />
      </div>
    {/if}

    <div class="flex min-w-0 flex-1 items-center gap-2 px-3">
      {#if editingTitle}
        <!-- svelte-ignore a11y_autofocus -->
        <input
          type="text"
          autofocus
          bind:value={draftTitle}
          onblur={saveTitleEdit}
          onkeydown={(e) => {
            if (e.key === 'Enter') saveTitleEdit();
            if (e.key === 'Escape') editingTitle = false;
          }}
          aria-label="Session title"
          class="nasa-title w-full max-w-[280px] rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-input)] px-2 py-0.5 text-[14px] text-[var(--text-primary)] outline-none"
        />
      {:else}
        <button
          type="button"
          class="group flex min-w-0 max-w-full items-center gap-1.5 rounded-[var(--radius-ctrl)] px-1.5 py-0.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
          onclick={beginTitleEdit}
          title="Rename session"
        >
          <h1 class="nasa-title truncate text-[14px] font-medium text-[var(--text-primary)]">
            {cockpit.activeSession.title}
          </h1>
          <Icon
            name="edit"
            size={11}
            class="shrink-0 text-[var(--text-muted)] opacity-0 transition-opacity duration-100 ease-out group-hover:opacity-100"
          />
        </button>
      {/if}

      {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
        <span
          class="hidden max-w-[140px] shrink-0 items-center gap-1 truncate rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)] md:inline-flex"
          title={cockpit.activeWorkspace.root_path}
        >
          <Icon name="folder" size={11} class="text-[var(--text-muted)]" />
          <span class="truncate">{cockpit.activeWorkspace.name}</span>
        </span>
      {/if}

      {#if cockpit.activePermissionProfileName || cockpit.activeSession.permission_overrides}
        <span
          class="mc-mono hidden shrink-0 items-center gap-1 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10.5px] text-[var(--text-secondary)] lg:inline-flex"
          title="Active permission profile{cockpit.activeSession.permission_overrides ? ' (with session overrides)' : ''}"
        >
          <Icon name="shield" size={10} class="text-[var(--accent-paper)]" />
          <span>{cockpit.activePermissionProfileName ?? 'custom'}{cockpit.activeSession.permission_overrides ? '*' : ''}</span>
        </span>
      {/if}
    </div>
  </div>

  <!-- Center: Prominent equal-width Chat / Work mode switch -->
  <div class="flex items-center justify-center px-3">
    <div
      class="inline-flex items-stretch rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] divide-x divide-[var(--border-strong)]"
      role="group"
      aria-label="Session mode"
    >
      <button
        type="button"
        class="flex h-[30px] w-[88px] items-center justify-center gap-1.5 whitespace-nowrap text-[12.5px] font-semibold transition-colors duration-100 ease-out {cockpit.activeSession.mode === 'chat'
          ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.switchMode('chat')}
      >
        <Icon name="message" size={13} />
        <span>Chat</span>
      </button>
      <button
        type="button"
        class="flex h-[30px] w-[88px] items-center justify-center gap-1.5 whitespace-nowrap text-[12.5px] font-semibold transition-colors duration-100 ease-out {cockpit.activeSession.mode === 'work'
          ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.switchMode('work')}
      >
        <Icon name="folder" size={13} />
        <span>Work</span>
      </button>
    </div>
  </div>

  <!-- Right: Active alert state (only when non-idle) + Inspector drawer toggles -->
  <div class="flex min-w-0 items-stretch justify-end">
    {#if activeAlertState}
      <div
        class="flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3"
        role="status"
        aria-label="Session status"
      >
        <span
          class="mc-lamp {activeAlertState.tone === 'live'
            ? 'mc-lamp-live animate-pulse-dot'
            : activeAlertState.tone === 'cyan'
              ? 'bg-[var(--accent-paper)]'
              : activeAlertState.tone === 'amber'
                ? 'bg-[var(--accent-amber)]'
                : 'bg-[var(--accent-red)]'}"
        ></span>
        <span
          class="mc-label {activeAlertState.tone === 'live' || activeAlertState.tone === 'cyan'
            ? 'text-[var(--accent-paper)]'
            : activeAlertState.tone === 'amber'
              ? 'text-[var(--accent-amber-badge)]'
              : 'text-[var(--accent-red)]'}"
        >
          {activeAlertState.label}
        </span>
      </div>
    {/if}

    <div class="flex h-full items-stretch border-l border-[var(--line)]">
      {#key cockpit.activeSession.id}
        {#if cockpit.activeSession.id}<Whiteboard session={cockpit.activeSession.id} />{/if}
      {/key}
      <button
        type="button"
        class="flex h-full items-center gap-1.5 border-r border-[var(--line)] border-b-2 px-3 transition-colors duration-100 ease-out {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'subagents'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('subagents')}
        title="Subagents (Ctrl+\)"
        aria-label="Subagents"
      >
        <Icon name="bot" size={14} />
        {#if cockpit.activeSessionSubagents.length > 0}
          <span class="mc-mono text-[11px] font-semibold text-[var(--accent-paper)]">
            {cockpit.activeSessionSubagents.length}
          </span>
        {/if}
      </button>

      <button
        type="button"
        class="flex h-full items-center border-b-2 px-3 transition-colors duration-100 ease-out {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'memory'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('memory')}
        title="Workspace & Memory (Ctrl+\)"
        aria-label="Workspace and Memory"
      >
        <Icon name="panel-right" size={14} />
      </button>
    </div>
  </div>
</header>
