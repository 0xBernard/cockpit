<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ProviderProfile } from '$lib/types/cockpit';
  import ChatGptUsage from './ChatGptUsage.svelte';

  let { provider, onchange }: { provider: ProviderProfile; onchange?: () => void } = $props();
  let error = $state('');
  async function account(action: 'login' | 'logout') {
    error = '';
    try {
      await cockpit.chatGptAccount(action);
    } catch (e) {
      error = String(e);
    } finally {
      onchange?.();
    }
  }
</script>

<div class="space-y-2 text-xs">
  <p class="leading-relaxed text-[var(--text-secondary)]">
    Use your ChatGPT plan directly in Cockpit. No CLI or API key required.
    <ChatGptUsage />
  </p>
  {#if !cockpit.canManageChatGpt}
    <p>Sign in from the Windows desktop app on the daemon host.</p>
  {:else if cockpit.chatGptPending}
    <p role="status">{cockpit.chatGptPending === 'login' ? 'Finish sign-in in your browser…' : 'Signing out…'}</p>
  {:else}
    <div class="flex flex-wrap items-center gap-3">
      {#if !provider.health.authenticated || !provider.models.length}
        <button type="button" class="rounded-full bg-white px-4 py-2 font-semibold text-black"
          onclick={() => account('login')}>Continue with ChatGPT</button>
      {/if}
      {#if provider.health.authenticated}
        <span>{provider.models.length ? 'Using ChatGPT plan' : 'Connected · no models loaded'}</span>
        <button type="button" class="text-[var(--accent-blue)] disabled:opacity-50"
          disabled={cockpit.sessions.some(s => s.active_provider === provider.id && s.status === 'streaming')}
          onclick={() => account('logout')}>Sign out</button>
      {/if}
    </div>
  {/if}
  {#if error}<p role="alert" class="text-[var(--accent-amber)]">{error}</p>{/if}
</div>
