<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';

  let editingTitle = $state(false);
  let draftTitle = $state('');

  let activeGate = $derived(cockpit.activeAwaitingGate);
  let activeRun = $derived(cockpit.activeWorkflowRun);
  let activeBinding = $derived(cockpit.activeBinding);

  let sessionState = $derived.by(() => {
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
    if (activeBinding) {
      return { label: `SYNC #${activeBinding.last_synced_msg_seq}`, tone: 'green' as const };
    }
    return { label: 'READY', tone: 'nominal' as const };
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
  class="@container flex h-11 shrink-0 items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-sidebar)]"
>
  <!-- Left: Sidebar toggle + small Worm wordmark in annunciator + breadcrumb & Helvetica session title -->
  <div class="flex min-w-0 flex-1 items-stretch">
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
    {/if}

    <!-- Small worm wordmark cell in annunciator strip -->
    <div
      class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-2.5 @[700px]:flex"
    >
      <WormWordmark width={68} class="text-[var(--nasa-red)]" />
    </div>

    <div class="flex min-w-0 flex-1 items-center gap-1.5 px-2.5">
      <span class="mc-label shrink-0 text-[var(--text-muted)]">
        {cockpit.activeSession.mode === 'work' ? 'WORK' : 'CHAT'}
      </span>

      {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
        <span class="mc-mono hidden shrink-0 text-[11px] text-[var(--text-muted)] @[880px]:inline">·</span>
        <span
          class="mc-mono hidden max-w-[100px] shrink-0 truncate text-[10.5px] font-medium uppercase tracking-[0.06em] text-[var(--text-secondary)] @[880px]:inline"
          title={cockpit.activeWorkspace.root_path}
        >
          {cockpit.activeWorkspace.name}
        </span>
      {/if}

      <span class="mc-mono shrink-0 text-[11px] text-[var(--text-muted)]">·</span>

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
          class="nasa-title w-full max-w-[340px] rounded-[var(--radius-ctrl)] border border-[var(--border-focus)] bg-[var(--bg-input)] px-2 py-0.5 text-[14px] text-[var(--text-primary)] outline-none"
        />
      {:else}
        <button
          type="button"
          class="group flex min-w-0 max-w-full items-center gap-1.5 rounded-[var(--radius-ctrl)] px-1.5 py-0.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
          onclick={beginTitleEdit}
          title="Rename session"
        >
          <h1 class="nasa-title truncate text-[14px] text-[var(--text-primary)]">
            {cockpit.activeSession.title}
          </h1>
          <Icon
            name="edit"
            size={11}
            class="shrink-0 text-[var(--text-muted)] opacity-0 transition-opacity duration-100 ease-out group-hover:opacity-100"
          />
        </button>
      {/if}
    </div>
  </div>

  <!-- Right: Annunciator telemetry cells separated by 1px vertical rules -->
  <div class="flex shrink-0 items-stretch">
    <!-- Cell 1: Provider · Model (spec callout) -->
    <button
      type="button"
      class="hidden h-full items-center gap-2 border-l border-[var(--line)] px-2.5 text-left transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] @[700px]:flex"
      onclick={() => {
        cockpit.workflowPickerOpen = false;
        cockpit.modelPickerOpen = !cockpit.modelPickerOpen;
      }}
      title="Switch model (Ctrl+M)"
    >
      <span
        class="mc-lamp {!cockpit.activeProvider.enabled || !cockpit.activeProvider.health.reachable
          ? 'bg-[var(--accent-amber)]'
          : cockpit.activeSession.status === 'streaming'
            ? 'mc-lamp-live animate-pulse-dot'
            : 'bg-[var(--accent-paper)]'}"
      ></span>
      <span class="mc-mono max-w-[190px] truncate text-[10.5px] uppercase tracking-[0.04em] text-[var(--text-primary)]">
        <span class="text-[var(--text-muted)]">{cockpit.activeProvider.name}</span>
        <span class="mx-1 text-[var(--text-muted)]">·</span>
        <span class="font-medium">{cockpit.activeModel.display_name}</span>
      </span>
    </button>

    <!-- Cell 2: Session State -->
    <div
      class="hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-2.5 @[520px]:flex"
      role="status"
      aria-label="Session status"
    >
      <span
        class="mc-lamp {sessionState.tone === 'live'
          ? 'mc-lamp-live animate-pulse-dot'
          : sessionState.tone === 'cyan'
            ? 'bg-[var(--accent-paper)]'
            : sessionState.tone === 'amber'
              ? 'bg-[var(--accent-amber)]'
              : sessionState.tone === 'red'
                ? 'bg-[var(--accent-red)]'
                : 'bg-[var(--accent-green)]'}"
      ></span>
      <span
        class="mc-label {sessionState.tone === 'live' || sessionState.tone === 'cyan'
          ? 'text-[var(--accent-paper)]'
          : sessionState.tone === 'amber'
            ? 'text-[var(--accent-amber-badge)]'
            : sessionState.tone === 'red'
              ? 'text-[var(--accent-red)]'
              : 'text-[var(--text-secondary)]'}"
      >
        {sessionState.label}
      </span>
    </div>

    <!-- Cell 3: Connection / Provider Link -->
    <div
      class="hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-2.5 @[880px]:flex"
      title="{cockpit.healthyProviderCount} of {cockpit.providers.length} providers online"
    >
      <span
        class="mc-lamp {cockpit.healthyProviderCount > 0
          ? 'bg-[var(--accent-green)]'
          : 'bg-[var(--accent-amber)]'}"
      ></span>
      <span class="mc-mono text-[10.5px] uppercase tracking-[0.04em] text-[var(--text-secondary)]">
        {cockpit.isDesktop ? 'IPC' : 'WEB'} · {cockpit.healthyProviderCount}/{cockpit.providers.length}
      </span>
    </div>

    <!-- Cell 4: Mode & Approval Policy -->
    <div class="flex h-full items-center gap-1.5 border-l border-[var(--line)] px-2.5">
      <div
        class="flex shrink-0 items-center rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] divide-x divide-[var(--line)]"
        role="group"
        aria-label="Mode"
      >
        <button
          type="button"
          class="mc-label whitespace-nowrap px-2 py-1 text-[10px] transition-colors duration-100 ease-out {cockpit.activeSession.mode === 'chat'
            ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
          onclick={() => cockpit.switchMode('chat')}
        >
          CHAT
        </button>
        <button
          type="button"
          class="mc-label flex items-center gap-1 whitespace-nowrap px-2 py-1 text-[10px] transition-colors duration-100 ease-out {cockpit.activeSession.mode === 'work'
            ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
            : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
          onclick={() => cockpit.switchMode('work')}
        >
          <Icon name="folder" size={10} />
          <span>WORK</span>
        </button>
      </div>

      {#if cockpit.activeSession.mode === 'work'}
        <button
          type="button"
          class="mc-label flex items-center gap-1 whitespace-nowrap rounded-[var(--radius-ctrl)] border px-2 py-1 text-[10px] transition-colors duration-100 ease-out {cockpit.activeSession
            .approval_policy === 'yolo'
            ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
            : 'border-[var(--line)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'}"
          onclick={() =>
            cockpit.setApprovalPolicy(
              cockpit.activeSession.approval_policy === 'manual' ? 'yolo' : 'manual'
            )}
          title="Work approval policy"
        >
          <Icon name={cockpit.activeSession.approval_policy === 'yolo' ? 'zap' : 'shield'} size={11} />
          <span>{cockpit.activeSession.approval_policy === 'yolo' ? 'YOLO' : 'MANUAL'}</span>
        </button>
      {/if}
    </div>

    <!-- Cell 5: Inspector Drawer Triggers -->
    <div class="flex h-full items-stretch border-l border-[var(--line)]">
      <button
        type="button"
        class="flex h-full items-center gap-1.5 border-r border-[var(--line)] border-b-2 px-2.5 transition-colors duration-100 ease-out {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'subagents'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('subagents')}
        title="Subagents (Ctrl+\)"
        aria-label="Subagents"
      >
        <Icon name="bot" size={13} />
        {#if cockpit.activeSessionSubagents.length > 0}
          <span class="mc-mono text-[10.5px] font-semibold text-[var(--accent-paper)]">
            {cockpit.activeSessionSubagents.length}
          </span>
        {/if}
      </button>

      <button
        type="button"
        class="flex h-full items-center border-b-2 px-2.5 transition-colors duration-100 ease-out {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'memory'
          ? 'border-b-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'border-b-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('memory')}
        title="Memory (Ctrl+\)"
        aria-label="Memory"
      >
        <Icon name="panel-right" size={13} />
      </button>
    </div>
  </div>
</header>
