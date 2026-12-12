<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { getVersion } from '@tauri-apps/api/app';
  import { onMount } from 'svelte';

  let installed = $state('');
  let available = $state<string | null>(null);
  let busy = $state(false);
  let message = $state('');
  onMount(() => {
    void getVersion().then(v => installed = v).catch(() => installed = '');
  });

  async function update() {
    busy = true;
    try {
      if (available) {
        message = 'Downloading and verifying installer…';
        const path = await invoke<string>('download_update', { version: available });
        message = `Checksum verified. Close Cockpit and run ${path}`;
        available = null;
      } else {
        message = 'Checking GitHub releases…';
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

<section class="text-[#111111]">
  <div class="flex items-center justify-between gap-3">
    <h3 class="font-semibold">Cockpit {installed}</h3>
    <button class="rounded-lg border border-[var(--border-strong)] px-3 py-2 hover:bg-[#F3F2EE] disabled:opacity-50"
      disabled={busy} onclick={update}>{available ? 'Download installer' : 'Check for updates'}</button>
  </div>
  <p role="status" class="mt-1 break-all">{message}</p>
</section>
