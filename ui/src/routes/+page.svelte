<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import Sidebar from '$lib/components/Sidebar.svelte';
  import ChatHeader from '$lib/components/ChatHeader.svelte';
  import MessageStream from '$lib/components/MessageStream.svelte';
  import Composer from '$lib/components/Composer.svelte';
  import RightDrawer from '$lib/components/RightDrawer.svelte';
  import UsageDashboard from '$lib/components/UsageDashboard.svelte';
  import ProvidersView from '$lib/components/ProvidersView.svelte';
  import Setup from '$lib/components/Setup.svelte';
  import SettingsModal from '$lib/components/SettingsModal.svelte';
  import CommandPalette from '$lib/components/CommandPalette.svelte';

  let composerDraft = $state('');

  onMount(() => {
    cockpit.initTheme();
    let cleanupDesktop: (() => void) | undefined;
    void cockpit.initDesktop().then((fn) => {
      cleanupDesktop = fn;
      if (cockpit.isDesktop && cockpit.liveProviderIds.length) {
        cockpit.setupOpen = !localStorage.getItem('cockpit.setup.v1');
      }
    });

    const onKeydown = (e: KeyboardEvent) => {
      if (cockpit.setupOpen || (cockpit.isDesktop && !cockpit.bootstrapped)) return;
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
        } else if (cockpit.modelPickerOpen) {
          cockpit.modelPickerOpen = false;
        } else if (cockpit.workflowPickerOpen) {
          cockpit.workflowPickerOpen = false;
        } else if (cockpit.activeSession.status === 'streaming') {
          cockpit.cancelTurn();
        }
      }
    };

    window.addEventListener('keydown', onKeydown);
    return () => {
      window.removeEventListener('keydown', onKeydown);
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
      <h1 class="text-lg font-semibold">Connecting to {cockpit.daemonHost || 'Cockpit'}</h1>
      {#if cockpit.syncProblem || cockpit.daemonStatus === 'reconnecting'}
        <p role="status" class="text-sm text-[var(--text-secondary)]">Waiting for the daemon. Check your network and server connection. Cockpit will retry automatically.</p>
        {#if cockpit.syncProblem}<p class="break-words text-xs">{cockpit.syncProblem}</p>{/if}
        <button class="text-sm text-[var(--accent-blue)]" onclick={() => cockpit.resyncFromDaemon()}>Retry now</button>
      {/if}
    </section>
  </main>
{:else}
<div class="flex h-screen w-screen overflow-hidden bg-[var(--bg-canvas)] text-[var(--text-primary)]">
  {#if !cockpit.sidebarCollapsed}
    <Sidebar />
  {/if}

  <main class="flex min-w-0 flex-1 flex-col overflow-hidden">
    {#if cockpit.isDesktop && (cockpit.daemonStatus !== 'connected' || cockpit.syncProblem)}
      <div
        role="status"
        class="flex items-center justify-center gap-2 border-b border-[var(--accent-amber)]/35 bg-[var(--accent-amber-soft)] px-3 py-1.5 text-xs font-medium text-[var(--accent-amber)]"
      >
        <span class="h-1.5 w-1.5 animate-pulse rounded-full bg-[var(--accent-amber)]"></span>
        <span>Reconnecting to {cockpit.daemonHost || 'Cockpit'}. Displayed results may be out of date.</span>
        <button class="underline" onclick={() => cockpit.resyncFromDaemon()}>Refresh</button>
      </div>
    {/if}

    {#if cockpit.daemonMode === 'remote'}
      <div class="flex items-center justify-between gap-3 border-b border-[var(--border-subtle)] px-4 py-1.5 text-xs text-[var(--text-secondary)]">
        <span>Remote · {cockpit.daemonHost}</span>
        <button class="text-[var(--accent-blue)]" onclick={() => cockpit.resyncFromDaemon()}>Refresh sessions</button>
      </div>
    {/if}
    {#if cockpit.activeView === 'chat'}
      <ChatHeader />
      <MessageStream />
      <Composer bind:draft={composerDraft} />
    {:else if cockpit.activeView === 'usage'}
      <UsageDashboard />
    {:else if cockpit.activeView === 'providers'}
      <ProvidersView />
    {/if}
  </main>

  {#if cockpit.activeView === 'chat' && cockpit.rightDrawerOpen}
    <RightDrawer />
  {/if}
</div>

{#if cockpit.setupOpen}
  <Setup />
{/if}

{#if cockpit.settingsOpen}
  <SettingsModal />
{/if}

{#if cockpit.commandPaletteOpen}
  <CommandPalette />
{/if}

{/if}

{#if cockpit.toasts.length > 0}
  <div
    class="pointer-events-none fixed right-4 bottom-4 z-50 flex flex-col gap-2"
    aria-live="polite"
  >
    {#each cockpit.toasts as toast (toast.id)}
      <div
        class="pointer-events-auto rounded-lg border px-3.5 py-2 text-xs font-medium shadow-lg {toast.tone === 'success'
          ? 'border-[var(--accent-green)]/40 bg-[var(--bg-elevated)] text-[var(--accent-green)]'
          : toast.tone === 'warning'
            ? 'border-[var(--accent-amber)]/40 bg-[var(--bg-elevated)] text-[var(--accent-amber)]'
            : toast.tone === 'error'
              ? 'border-[var(--accent-red)]/40 bg-[var(--bg-elevated)] text-[var(--accent-red)]'
              : 'border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-primary)]'}"
      >
        {toast.message}
      </div>
    {/each}
  </div>
{/if}
