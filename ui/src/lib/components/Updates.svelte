<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { getVersion } from '@tauri-apps/api/app';
  import { onMount } from 'svelte';
  import { updates } from '$lib/stores/updates.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';

  let { hasDraft }: { hasDraft: boolean } = $props();
  let mounted = false;
  let installed = $state('');
  const available = $derived(updates.available);
  const busy = $derived(updates.checking || updates.installing);
  let message = $state('');
  let checked = $state(false);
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
    message = '';
    checked = false;
    try {
      if (available) {
        updates.installing = true;
        const version = available;
        message = `Preparing Cockpit ${version}…`;
        await invoke('prepare_update', { version });
        if (!mounted || !cockpit.settingsOpen || blocker) {
          message = '';
          return;
        }
        message = 'Restarting…';
        await invoke('install_update', { version });
      } else {
        await updates.check();
        checked = true;
      }
    } catch (e) {
      message = String(e);
      // The release may have changed while the dialog was open.
      if (updates.installing) {
        updates.installing = false;
        void updates.check().catch(() => {});
      }
    } finally {
      updates.installing = false;
    }
  }
</script>

<section class="text-[var(--text-primary)]">
  <div class="flex items-center justify-between gap-3">
    <h3 class="font-semibold">Cockpit {installed}</h3>
    <button class="border border-[var(--border-strong)] px-3 py-2 font-medium hover:bg-[var(--btn-primary-bg)] hover:text-[var(--btn-primary-text)] disabled:opacity-50"
      disabled={busy || (!!available && !!blocker)} onclick={update}>{updates.checking ? 'Checking…' : available ? 'Install and restart' : 'Check for updates'}</button>
  </div>
  <p role="status" class="mt-1 break-words">
    {#if available}
      Cockpit {available} is available. {blocker || message}
    {:else}
      {message || (checked ? 'No newer release found.' : '')}
    {/if}
  </p>
</section>
