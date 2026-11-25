<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Icon from './Icon.svelte';

  let editingTitle = $state(false);
  let draftTitle = $state('');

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
  class="flex h-[50px] shrink-0 items-center justify-between gap-2.5 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3.5"
>
  <!-- Left: Sidebar toggle + Editable title -->
  <div class="flex min-w-0 flex-1 items-center gap-2">
    {#if cockpit.sidebarCollapsed}
      <button
        type="button"
        class="shrink-0 rounded-md p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Expand sidebar (Ctrl+B)"
        onclick={() => (cockpit.sidebarCollapsed = false)}
      >
        <Icon name="panel-left" size={16} />
      </button>
    {/if}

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
        class="w-full max-w-[380px] rounded-md border border-[var(--border-focus)] bg-[var(--bg-input)] px-2 py-1 text-sm font-medium text-[var(--text-primary)] outline-none"
      />
    {:else}
      <button
        type="button"
        class="group flex min-w-0 max-w-full items-center gap-1.5 rounded-md px-1.5 py-1 text-left hover:bg-[var(--bg-hover)]"
        onclick={beginTitleEdit}
        title="Rename"
      >
        <h1 class="truncate text-sm font-semibold tracking-tight text-[var(--text-primary)]">
          {cockpit.activeSession.title}
        </h1>
        <Icon
          name="edit"
          size={12}
          class="shrink-0 text-[var(--text-muted)] opacity-0 transition group-hover:opacity-100"
        />
      </button>
    {/if}

    {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
      <span
        class="hidden items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[0.7rem] text-[var(--text-secondary)] sm:inline-flex"
      >
        <Icon name="folder" size={11} class="text-[var(--accent-blue)]" />
        <span>{cockpit.activeWorkspace.name}</span>
      </span>
    {/if}
  </div>

  <!-- Right: Mode + Approval + Drawer Toggles -->
  <div class="flex shrink-0 items-center gap-1.5">
    <div
      class="flex shrink-0 items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[0.7rem] font-medium"
      role="group"
      aria-label="Mode"
    >
      <button
        type="button"
        class="whitespace-nowrap rounded-md px-2 py-1 transition {cockpit.activeSession.mode === 'chat'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.switchMode('chat')}
      >
        Chat
      </button>
      <button
        type="button"
        class="flex items-center gap-1 whitespace-nowrap rounded-md px-2 py-1 transition {cockpit.activeSession.mode === 'work'
          ? 'bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]'
          : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.switchMode('work')}
      >
        <Icon name="folder" size={11} />
        <span>Work</span>
      </button>
    </div>

    {#if cockpit.activeSession.mode === 'work'}
      <button
        type="button"
        class="flex items-center gap-1 whitespace-nowrap rounded-lg border px-2 py-1 text-[0.7rem] font-medium transition {cockpit.activeSession
          .approval_policy === 'yolo'
          ? 'border-[var(--accent-amber)]/40 bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'
          : 'border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
        onclick={() =>
          cockpit.setApprovalPolicy(
            cockpit.activeSession.approval_policy === 'manual' ? 'yolo' : 'manual'
          )}
      >
        <Icon name={cockpit.activeSession.approval_policy === 'yolo' ? 'zap' : 'shield'} size={12} />
        <span>{cockpit.activeSession.approval_policy === 'yolo' ? 'YOLO' : 'Manual'}</span>
      </button>
    {/if}

    <div class="flex items-center gap-0.5 border-l border-[var(--border-subtle)] pl-1.5">
      <button
        type="button"
        class="flex items-center gap-1 rounded-lg px-2 py-1.5 text-xs font-medium transition {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'subagents'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('subagents')}
        title="Subagents"
        aria-label="Subagents"
      >
        <Icon name="bot" size={14} />
        {#if cockpit.activeSessionSubagents.length > 0}
          <span
            class="tabular-nums rounded-full bg-[var(--accent-blue-soft)] px-1.5 py-[1px] text-[0.64rem] font-semibold text-[var(--accent-blue)]"
          >
            {cockpit.activeSessionSubagents.length}
          </span>
        {/if}
      </button>

      <button
        type="button"
        class="flex items-center gap-1 rounded-lg p-1.5 text-xs font-medium transition {cockpit.rightDrawerOpen &&
        cockpit.rightDrawerTab === 'memory'
          ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
          : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]'}"
        onclick={() => cockpit.toggleRightDrawer('memory')}
        title="Memory"
        aria-label="Memory"
      >
        <Icon name="panel-right" size={14} />
      </button>
    </div>
  </div>
</header>
