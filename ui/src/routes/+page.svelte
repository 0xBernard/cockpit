<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { quickHashHex } from '$lib/utils/format';
  import Sidebar from '$lib/components/Sidebar.svelte';
  import ChatHeader from '$lib/components/ChatHeader.svelte';
  import MessageStream from '$lib/components/MessageStream.svelte';
  import Composer from '$lib/components/Composer.svelte';
  import RightDrawer from '$lib/components/RightDrawer.svelte';
  import UsageDashboard from '$lib/components/UsageDashboard.svelte';
  import ProvidersView from '$lib/components/ProvidersView.svelte';
  import SettingsModal from '$lib/components/SettingsModal.svelte';
  import CommandPalette from '$lib/components/CommandPalette.svelte';
  import TitleBlockRail from '$lib/components/TitleBlockRail.svelte';
  import Icon from '$lib/components/Icon.svelte';

  let composerDraft = $state('');

  let drawingNo = $derived(
    cockpit.activeView === 'usage'
      ? 'CKPT-002'
      : cockpit.activeView === 'providers'
        ? 'CKPT-003'
        : 'CKPT-001'
  );

  let drawingSerial = $derived(
    cockpit.activeView === 'chat'
      ? `SN ${quickHashHex(cockpit.activeSession.id).slice(0, 4).toUpperCase()}`
      : cockpit.activeView === 'usage'
        ? `EVT ${String(cockpit.usageEvents.length).padStart(4, '0')}`
        : `PRV ${String(cockpit.providers.length).padStart(2, '0')}`
  );

  onMount(() => {
    cockpit.initTheme();
    let cleanupDesktop: (() => void) | undefined;
    void cockpit.initDesktop().then((fn) => {
      cleanupDesktop = fn;
    });

    const onKeydown = (e: KeyboardEvent) => {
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

<div class="flex h-screen w-screen flex-col overflow-hidden bg-[var(--bg-canvas)] text-[var(--text-primary)]">
  <!-- Signature Move 2: Full-width continuous NASA-red 4px structural band -->
  <div class="nasa-top-band" aria-hidden="true"></div>

  <div class="flex min-h-0 flex-1 overflow-hidden">
    {#if !cockpit.sidebarCollapsed}
      <Sidebar />
    {/if}

    <main class="flex min-w-0 flex-1 flex-col overflow-hidden">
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

    <!-- Signature Move 3: Persistent engineering drawing-sheet vertical title block -->
    <TitleBlockRail
      dwgNo={drawingNo}
      rev="REV C"
      sheet="SHEET 1 OF 1"
      scale="SCALE —"
      serial={drawingSerial}
    />
  </div>
</div>

{#if cockpit.settingsOpen}
  <SettingsModal />
{/if}

{#if cockpit.commandPaletteOpen}
  <CommandPalette />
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
