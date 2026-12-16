<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ProviderQuota } from '$lib/types/cockpit';
  import { isCloudProfile, type CloudStatus } from './cloudProfiles';
  import AccountUsage from './AccountUsage.svelte';

  const profile = $derived(cockpit.providers.find(p => p.id === 'opencode-go'));
  let available = $state(false);
  let busy = $state(false);
  let quota = $state<ProviderQuota>();
  let failure = $state('');
  onMount(() => {
    if (!cockpit.daemonMode?.startsWith('local_') || !profile || profile.enabled || !isCloudProfile(profile)) return;
    void invoke<CloudStatus>('cloud_key', { provider: profile.id, action: 'status' })
      .then(status => available = status.saved || status.legacy).catch(() => {});
  });

  async function check() {
    if (busy) return;
    busy = true;
    failure = '';
    quota = undefined;
    try {
      quota = await invoke<ProviderQuota>('go_usage');
    } catch {
      failure = 'Could not read the local Go key. Check OpenCode Go API in Providers.';
    } finally {
      busy = false;
    }
  }
</script>

{#if available && profile && !profile.enabled && cockpit.daemonMode?.startsWith('local_')}
  <section class="col-span-12 space-y-2 px-3.5 sm:col-span-6 xl:col-span-3 py-2.5 text-xs">
    <div class="flex items-center justify-between gap-2">
      <strong>OpenCode Go API</strong>
      <button class="text-[var(--accent-blue)]" disabled={busy} onclick={check}>
        {busy ? 'Checking…' : quota ? 'Refresh Go usage' : 'Check Go usage'}
      </button>
    </div>
    {#if quota}<AccountUsage {quota} />
    {:else}<p class="text-[var(--text-secondary)]">{failure || 'Use the local Go key for this check only. The provider stays disabled.'}</p>{/if}
  </section>
{/if}
