<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { getVersion } from '@tauri-apps/api/app';
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';

  let { hasDraft }: { hasDraft: boolean } = $props();
  let mounted = false;
  let installed = $state('');
  let available = $state<string | null>(null);
  let busy = $state(false);
  let message = $state('');
  const blocker = $derived(
    hasDraft || cockpit.workflowExitGuard ? 'Unsaved draft' :
    cockpit.installingProviderId ? 'CLI installation in progress' :
    cockpit.daemonMode !== 'remote' && (cockpit.sessions.some(s => s.status === 'streaming') ||
      cockpit.workflowRuns.some(r => r.status === 'running')) ? 'Local run in progress' : ''
  );
  onMount(() => {
    mounted = true;
    void getVersion().then(v => installed = v).catch(() => installed = '');
    return () => { mounted = false; };
  });

  async function update() {
    if (busy || (available && blocker)) return;
    busy = true;
    try {
      if (available) {
        const version = available;
        message = `Preparing Cockpit ${version}…`;
        await invoke('prepare_update', { version });
        if (!mounted || !cockpit.settingsOpen || blocker) {
          message = `Cockpit ${version} is available.`;
          return;
        }
        message = 'Restarting…';
        await invoke('install_update', { version });
      } else {
        message = 'Checking…';
        available = await invoke<string | null>('check_update');
        message = available ? `Cockpit ${available} is available.` : 'No newer release found.';
      }
    } catch (e) {
      message = String(e);
      available = null;
    } finally {
      busy = false;
    }
  }
</script>

<section class="text-[var(--text-primary)]">
  <div class="flex items-center justify-between gap-3">
    <h3 class="font-semibold">Cockpit {installed}</h3>
    <button class="border border-[var(--border-strong)] px-3 py-2 font-medium hover:bg-[var(--btn-primary-bg)] hover:text-[var(--btn-primary-text)] disabled:opacity-50"
      disabled={busy || (!!available && !!blocker)} onclick={update}>{available ? 'Install and restart' : 'Check for updates'}</button>
  </div>
  <p role="status" class="mt-1 break-words">{available && blocker ? blocker : message}</p>
</section>
