<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  const provider = $derived(cockpit.providers.find(p => p.id === 'chatgpt' && p.transport === 'chatgpt_plan' && p.enabled));
  let pending = $state('');
  let problem = $state('');
  async function account(connect: boolean) {
    if (!provider || pending) return;
    const p = provider;
    pending = connect ? 'Finish sign-in in your browser…' : 'Signing out…';
    problem = '';
    try {
      await invoke('chatgpt_account', {connect});
    } catch (e) {
      problem = String(e);
    } finally {
      try {
        p.health = await transport.checkProviderHealth(p);
        p.models = [];
        if (p.health.authenticated) {
          const models = await transport.refreshProviderModels(p.id);
          p.models = models ?? [];
        }
      } catch (e) {
        problem = problem || String(e);
      }
      pending = '';
    }
  }
</script>

{#if provider && cockpit.daemonMode?.startsWith('local_')}
  <div class="my-3 space-y-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 text-xs">
    <p class="font-semibold">ChatGPT plan · Direct access</p>
    <p class="text-[var(--text-secondary)]">Uses your eligible ChatGPT allowance or credits, including for workers on this provider. Manage access and usage in ChatGPT settings.</p>
    {#if pending}
      <p role="status">{pending}</p>
    {:else}
      <div class="flex items-center gap-3">
        {#if !provider.health.authenticated || !provider.models.length}
          <button class="rounded-full bg-white px-4 py-2 font-semibold text-black" onclick={() => account(true)}>Continue with ChatGPT</button>
        {/if}
        {#if provider.health.authenticated}
          <span>{provider.models.length ? provider.models.length + ' models available' : 'Credentials saved · no models loaded'}</span>
          <button disabled={cockpit.sessions.some(s => s.status === 'streaming')} onclick={() => account(false)}>Sign out</button>
        {/if}
      </div>
    {/if}
    {#if problem}<p role="alert" class="text-[var(--accent-amber)]">{problem}</p>{/if}
  </div>
{/if}
