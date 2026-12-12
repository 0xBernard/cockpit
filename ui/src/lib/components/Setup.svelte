<script lang="ts">
  import ChatGptAccount from './ChatGptAccount.svelte';
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';

  let dialog: HTMLDialogElement;
  let chosen = $state('');
  let checking = $state(false);
  let error = $state('');
  const providers = $derived(cockpit.providers.filter(p => cockpit.liveProviderIds.includes(p.id) && p.enabled));
  const remote = $derived(cockpit.daemonMode?.startsWith('remote'));
  onMount(() => dialog.showModal());

  async function refresh() {
    chosen = '';
    checking = true;
    error = '';
    try {
      for (const p of providers) await cockpit.checkProviderHealth(p.id);
    } catch (e) {
      error = String(e);
    } finally {
      checking = false;
    }
  }

  function finish(view?: 'chat' | 'providers') {
    if (view === 'chat') {
      const [provider, model] = JSON.parse(chosen);
      cockpit.selectModel(provider, model);
    }
    if (view) cockpit.activeView = view;
    cockpit.setupOpen = false;
    localStorage.setItem('cockpit.setup.v1', 'done');
  }
</script>

<dialog bind:this={dialog} aria-labelledby="setup-heading" oncancel={() => finish()}
  class="m-auto max-h-[90vh] w-[540px] max-w-[94vw] rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-6 text-sm text-[var(--text-primary)] shadow-2xl backdrop:bg-black/60">
  <div class="flex items-center justify-between text-xs">
    <span class="font-semibold tracking-widest text-[var(--accent-blue)]">COCKPIT / SETUP</span>
    <button onclick={() => finish()}>Skip for now</button>
  </div>
  <h1 id="setup-heading" class="mt-4 text-xl font-semibold">Choose a model for this chat</h1>
  <p class="mt-1 text-[var(--text-secondary)]">Your driver can consult other models you assign. Each model receives the context shared with it, including any attached memory.</p>
  <div class="my-4 rounded-lg border border-[var(--border-subtle)] p-3 text-xs">
    <div class="mb-2 flex justify-between font-semibold">
      <span>{remote ? 'Remote daemon' : 'This computer'}</span>
      <button class="text-[var(--accent-blue)]" disabled={checking} onclick={refresh}>{checking ? 'Checking…' : 'Check again'}</button>
    </div>
    {#each providers as p (p.id)}
      <div class="flex justify-between gap-2 py-1">
        <span>{p.name}</span>
        <span class="text-[var(--text-secondary)]">
          {!p.health.reachable ? 'Unavailable' : p.health.authenticated === false ? 'Login required' : p.health.authenticated ? 'Signed in' : p.transport.endsWith('_cli') ? 'CLI detected' : 'Reachable'}
        </span>
      </div>
    {:else}
      Enable a provider in the daemon configuration to get started.
    {/each}
    {#if error}<p role="alert">{error}</p>{/if}
  </div>
  <ChatGptAccount />
  {#if providers.some(p => p.transport === 'codex_cli')}
    <details open={providers.some(p => p.transport === 'codex_cli' && !p.health.authenticated)} class="mb-4 text-xs">
      <summary class="cursor-pointer font-semibold">Using ChatGPT through Codex CLI</summary>
      <p class="mt-2 leading-relaxed text-[var(--text-secondary)]">
        On {remote ? 'the daemon host' : 'this computer'}, install the official Codex CLI if needed.
        Run <code>codex login</code> in a terminal and finish in your browser.
        Select Check again after sign-in. Restart the daemon if PATH changed.
        Keep credentials out of chat.
      </p>
    </details>
  {/if}
  <select aria-label="Model for current chat" bind:value={chosen} disabled={checking}
    class="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2">
    <option value="">Select a model…</option>
    {#each providers.filter(p => p.health.reachable && p.health.authenticated !== false) as p}
      {#each p.models as m}
        <option value={JSON.stringify([p.id, m.model_id])}>{p.name} / {m.display_name || m.model_id}</option>
      {/each}
    {/each}
  </select>
  <div class="mt-5 flex items-center justify-between">
    <button onclick={() => finish('providers')}>Configure providers</button>
    <button class="rounded-lg bg-[var(--accent-blue)] px-4 py-2 font-semibold text-black disabled:opacity-40"
      disabled={!chosen || checking || !cockpit.activeSession} onclick={() => finish('chat')}>Use model</button>
  </div>
  <p class="mt-3 text-xs text-[var(--text-muted)]">Reopen this guide from Providers anytime.</p>
</dialog>
