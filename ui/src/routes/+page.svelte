<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { updates } from '$lib/stores/updates.svelte';
  import UpdateButton from '$lib/components/UpdateButton.svelte';
  import Sidebar from '$lib/components/Sidebar.svelte';
  import ChatHeader from '$lib/components/ChatHeader.svelte';
  import MessageStream from '$lib/components/MessageStream.svelte';
  import Composer from '$lib/components/Composer.svelte';
  import RightDrawer from '$lib/components/RightDrawer.svelte';
  import UsageDashboard from '$lib/components/UsageDashboard.svelte';
  import UsagePopover from '$lib/components/UsagePopover.svelte';
  import ProvidersView from '$lib/components/ProvidersView.svelte';
  import Setup from '$lib/components/Setup.svelte';
  import SettingsModal from '$lib/components/SettingsModal.svelte';
  import CommandPalette from '$lib/components/CommandPalette.svelte';
  import Icon from '$lib/components/Icon.svelte';

  onMount(() => {
    cockpit.initTheme();
    const stopUpdates = cockpit.isDesktop && /Windows/i.test(navigator.userAgent)
      ? updates.watch() : undefined;
    const systemTheme = window.matchMedia('(prefers-color-scheme: light)');
    const syncSystemTheme = () => {
      if (cockpit.theme === 'system') cockpit.applyTheme();
    };
    systemTheme.addEventListener('change', syncSystemTheme);
    let cleanupDesktop: (() => void) | undefined;
    void cockpit.initDesktop().then((fn) => {
      cleanupDesktop = fn;
    });

    const onKeydown = (e: KeyboardEvent) => {
      if (cockpit.setupOpen || (cockpit.isDesktop && !cockpit.bootstrapped) || document.querySelector('dialog[open]')) return;
      const mod = e.ctrlKey || e.metaKey;

      if (mod && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        cockpit.commandPaletteOpen = !cockpit.commandPaletteOpen;
        return;
      }
      if (mod && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        cockpit.sidebarCollapsed = !cockpit.sidebarCollapsed;
        return;
      }
      if (mod && e.key === '\\') {
        e.preventDefault();
        cockpit.toggleRightDrawer();
        return;
      }
      if (mod && e.key.toLowerCase() === 'm') {
        e.preventDefault();
        cockpit.activeView = 'chat';
        cockpit.modelPickerOpen = !cockpit.modelPickerOpen;
        return;
      }
      if (mod && e.shiftKey && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        cockpit.createSession('work');
        return;
      }
      if (mod && !e.shiftKey && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        cockpit.createSession('chat');
        return;
      }
      if (e.key === 'Escape') {
        if (cockpit.commandPaletteOpen) {
          cockpit.commandPaletteOpen = false;
        } else if (cockpit.settingsOpen) {
          cockpit.settingsOpen = false;
        } else if (cockpit.usagePopoverOpen) {
          cockpit.usagePopoverOpen = false;
        } else if (cockpit.modelPickerOpen) {
          cockpit.modelPickerOpen = false;
        } else if (cockpit.workflowPickerOpen) {
          cockpit.workflowPickerOpen = false;
        } else if (cockpit.activeView !== 'chat') {
          cockpit.activeView = 'chat';
        } else if (cockpit.activeSession.status === 'streaming') {
          void cockpit.stopActiveTurn();
        }
      }
    };

    window.addEventListener('keydown', onKeydown);
    return () => {
      window.removeEventListener('keydown', onKeydown);
      systemTheme.removeEventListener('change', syncSystemTheme);
      stopUpdates?.();
      cleanupDesktop?.();
    };
  });
</script>

<svelte:head>
  <title>Cockpit</title>
</svelte:head>

{#if cockpit.isDesktop && !cockpit.bootstrapped}
  <main class="grid h-screen place-items-center bg-[var(--bg-canvas)] text-[var(--text-primary)]">
    <section class="max-w-lg space-y-3 p-6">
      <h1 class="nasa-title text-lg">Connecting to {cockpit.daemonHost || 'Cockpit'}</h1>
      {#if cockpit.syncProblem || cockpit.daemonStatus === 'reconnecting'}
        <p role="status" class="text-sm text-[var(--text-secondary)]">Reconnecting…</p>
        {#if cockpit.syncProblem}<p class="break-words text-xs">{cockpit.syncProblem}</p>{/if}
        <button class="text-sm text-[var(--accent-blue)]" onclick={() => cockpit.resyncFromDaemon()}>Retry now</button>
      {/if}
    </section>
  </main>
{:else}
<div class="flex h-screen w-screen flex-col overflow-hidden bg-[var(--bg-canvas)] text-[var(--text-primary)]">
  <!-- Signature Move 2: Full-width continuous NASA-red 4px structural band -->
  <div class="nasa-top-band" aria-hidden="true"></div>

  <div class="flex min-h-0 flex-1 overflow-hidden">
    {#if !cockpit.sidebarCollapsed}
      <Sidebar />
    {/if}

    <main class="flex min-w-0 flex-1 flex-col overflow-hidden">
      {#if cockpit.sidebarCollapsed}<UpdateButton />{/if}
      {#if cockpit.isDesktop && (cockpit.daemonStatus !== 'connected' || cockpit.syncProblem)}
        <div
          role="status"
          class="mc-mono flex items-center justify-center gap-2 border-b border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-3 py-1.5 text-[11px] font-medium text-[var(--accent-amber-badge)]"
        >
          <span class="mc-lamp animate-pulse-dot bg-[var(--accent-amber)]"></span>
          <span>Reconnecting to {cockpit.daemonHost || 'Cockpit'}…</span>
          <button class="mc-label underline" onclick={() => cockpit.resyncFromDaemon()}>Refresh</button>
        </div>
      {/if}
      {#if cockpit.policyProblem}
        <div role="alert" class="flex items-center justify-between gap-3 border-b border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-4 py-2 text-xs">
          <span>{cockpit.policyProblem} History and Stop remain available.</span>
          <button class="mc-label underline" onclick={() => cockpit.resyncFromDaemon()}>Refresh</button>
        </div>
      {/if}
      {#if cockpit.daemonMode === 'remote'}
        <div class="mc-mono flex items-center justify-between gap-3 border-b border-[var(--line)] px-4 py-1.5 text-xs text-[var(--text-secondary)]">
          <span>Remote · {cockpit.daemonHost}</span>
          <button class="mc-label text-[var(--accent-paper)]" onclick={() => cockpit.resyncFromDaemon()}>Refresh sessions</button>
        </div>
      {/if}

      {#if cockpit.activeView === 'chat'}
        <ChatHeader />
        <MessageStream />
        {#key cockpit.activeSessionId}
          {@const id = cockpit.activeSessionId}
          <Composer
            bind:draft={
              () => cockpit.composerDrafts.get(id)?.text ?? '',
              (text) => cockpit.updateComposerDraft(id, { text })
            }
            bind:attachments={
              () => cockpit.composerDrafts.get(id)?.attachments ?? [],
              (attachments) => cockpit.updateComposerDraft(id, { attachments })
            }
          />
        {/key}
      {:else if cockpit.activeView === 'usage'}
        <UsageDashboard />
      {:else if cockpit.activeView === 'providers'}
        <ProvidersView />
      {:else if cockpit.activeView === 'workflows' || cockpit.activeView === 'runs'}
        {#await cockpit.activeView === 'runs'
          ? import('$lib/components/workflows/WorkflowRunsView.svelte')
          : import('$lib/components/workflows/WorkflowsView.svelte')}
          <p role="status" class="m-auto text-sm text-[var(--text-secondary)]">Loading workflows…</p>
        {:then { default: WorkflowView }}
          <WorkflowView />
        {:catch}
          <p role="alert" class="m-auto text-sm text-[var(--text-secondary)]">Could not load workflows. Reopen Cockpit to try again.</p>
        {/await}
      {/if}
    </main>

    {#if cockpit.activeView === 'chat' && cockpit.rightDrawerOpen}
      <RightDrawer />
    {/if}
  </div>
</div>

{#if cockpit.usagePopoverOpen}
  <UsagePopover />
{/if}

{#if cockpit.setupOpen}
  <Setup />
{/if}

{#if cockpit.settingsOpen}
  <SettingsModal hasDraft={[...cockpit.composerDrafts.values()].some((draft) =>
    draft.text.trim() || draft.attachments.length
  )} />
{/if}

{#if cockpit.commandPaletteOpen}
  <CommandPalette />
{/if}

{/if}

{#if cockpit.toasts.length > 0}
  <div
    class="pointer-events-none fixed right-12 bottom-4 z-50 flex flex-col gap-1.5"
    aria-live="polite"
  >
    {#each cockpit.toasts as toast (toast.id)}
      <div
        class="pointer-events-auto flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-l-2 bg-[var(--bg-elevated)] px-3 py-2 text-xs {toast.tone === 'success'
          ? 'border-[var(--accent-green-border)] border-l-[var(--accent-green)] text-[var(--text-primary)]'
          : toast.tone === 'warning'
            ? 'border-[var(--accent-amber-border)] border-l-[var(--accent-amber)] text-[var(--text-primary)]'
            : toast.tone === 'error'
              ? 'border-[var(--accent-red-border)] border-l-[var(--accent-red)] text-[var(--text-primary)]'
              : 'border-[var(--border-strong)] border-l-[var(--accent-paper)] text-[var(--text-primary)]'}"
        style="box-shadow: var(--shadow-popover);"
      >
        <Icon
          name={toast.tone === 'success'
            ? 'check'
            : toast.tone === 'warning' || toast.tone === 'error'
              ? 'alert'
              : 'terminal'}
          size={13}
          class={toast.tone === 'success'
            ? 'text-[var(--accent-green)]'
            : toast.tone === 'warning'
              ? 'text-[var(--accent-amber-badge)]'
              : toast.tone === 'error'
                ? 'text-[var(--accent-red)]'
                : 'text-[var(--accent-paper)]'}
        />
        <span
          class="mc-label {toast.tone === 'success'
            ? 'text-[var(--accent-green)]'
            : toast.tone === 'warning'
              ? 'text-[var(--accent-amber-badge)]'
              : toast.tone === 'error'
                ? 'text-[var(--accent-red)]'
                : 'text-[var(--accent-paper)]'}"
        >
          {toast.tone === 'success'
            ? 'OK'
            : toast.tone === 'warning'
              ? 'WARN'
              : toast.tone === 'error'
                ? 'FAULT'
                : 'SYS'}
        </span>
        <span class="mc-mono text-[12px] text-[var(--text-primary)]">{toast.message}</span>
      </div>
    {/each}
  </div>
{/if}
