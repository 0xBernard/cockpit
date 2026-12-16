<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type { ProviderProfile } from '$lib/types/cockpit';
  import { changeKey, type CloudAction, type CloudStatus } from './cloudProfiles';

  let { provider, onconnected }: { provider: ProviderProfile; onconnected?: () => void } = $props();
  let input = $state<HTMLInputElement>();
  let status = $state<CloudStatus>();
  let busy = $state(false);
  let confirm = $state<'import' | 'forget' | null>(null);
  let notice = $state('');
  let failure = $state('');
  const external = $derived(provider.api_key_file || provider.api_key_env);
  const local = $derived(cockpit.isDesktop && cockpit.daemonMode?.startsWith('local_') &&
    /Windows/i.test(navigator.userAgent));

  async function native(action: string, key?: string | null) {
    const result = await invoke<CloudStatus>('cloud_key', { provider: provider.id, action, key: key ?? null });
    status = result;
    return result;
  }

  onMount(() => {
    if (local) void native('status').catch(() => failure = 'Could not check Windows credentials.');
  });

  async function change(action: CloudAction) {
    if (busy || !local || !input) return;
    const key = action === 'connect' ? input.value.trim() : null;
    if (action === 'connect' && !key) {
      failure = 'Enter an API key.';
      return;
    }
    input.value = '';
    busy = true;
    failure = notice = '';
    confirm = null;
    const oldFile = provider.api_key_file;
    try {
      await changeKey(provider, action, key, native,
        (id, patch) => transport.updateProviderConfig(id, patch),
        (id) => cockpit.checkProviderHealth(id));
      void cockpit.refreshQuotas('visible');
      if (action === 'forget') {
        notice = 'Saved key removed. Provider disabled.';
      } else if (action === 'connect' && oldFile) {
        notice = 'Connected. The old plaintext file remains at ' + oldFile + '. Remove it after checking the connection.';
      } else {
        notice = (action === 'import' ? 'Key moved to Windows Credential Manager' : 'Connected') +
          ' · ' + provider.models.length + ' models';
        onconnected?.();
      }
    } catch (error) {
      failure = typeof error === 'string' ? error : error instanceof Error ? error.message : 'Could not update the key.';
      if (action === 'import') failure += ' The original file was kept.';
    } finally {
      busy = false;
    }
  }
</script>

{#if local}
  <div class="space-y-2 text-xs">
    <form class="flex gap-2" onsubmit={(event) => { event.preventDefault(); void change('connect'); }}>
      <input bind:this={input} type="password" autocomplete="off" spellcheck="false"
        aria-label={provider.name + ' API key'} disabled={busy || !!confirm}
        placeholder={status?.saved ? 'Replace API key' : 'Paste API key'}
        class="min-w-0 flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-2" />
      <button type="submit" disabled={busy || !!confirm || !status} class="rounded-md bg-[var(--btn-primary-bg)] px-3 font-semibold text-[var(--btn-primary-text)] disabled:opacity-50">
        {busy ? 'Working…' : status?.saved ? 'Verify & replace' : 'Connect'}
      </button>
    </form>
    <p class="text-[var(--text-secondary)]">{status?.saved ? 'Key saved in Windows Credential Manager on this PC.' : 'Cockpit checks your key before saving it in Windows Credential Manager.'}</p>
    {#if external}
      <p>Currently using {external}. Connecting with a new key replaces this reference.</p>
    {/if}
    {#if confirm}
      <p>{confirm === 'import'
        ? 'Verify ' + provider.id + '.key, replace any saved key and remove the plaintext file after connection?'
        : 'Remove the saved key and disable ' + provider.name + '?'}</p>
      <button class="mr-3 font-semibold" onclick={() => confirm && change(confirm)}>{confirm === 'import' ? 'Verify & move' : 'Remove key'}</button>
      <button onclick={() => confirm = null}>Cancel</button>
    {:else}
      {#if status?.legacy}
        <button disabled={busy} class="mr-3 font-medium text-[var(--accent-blue)]" onclick={() => confirm = 'import'}>Protect existing key file</button>
      {/if}
      {#if status?.saved && !external}
        <button disabled={busy} class="text-[var(--text-secondary)] underline" onclick={() => confirm = 'forget'}>Forget saved key</button>
      {/if}
    {/if}
    {#if failure}<p role="alert" class="text-[var(--accent-red)]">{failure}</p>{/if}
    {#if notice}<p role="status" class="break-words">{notice}</p>{/if}
  </div>
{:else}
  <p class="text-xs">Manage this key on the Windows computer running Cockpit’s backend.</p>
{/if}
