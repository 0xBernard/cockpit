<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';

  // Mirrors the cockpit-core serde representation for this mock IPC smoke test.
  type MockTurnEvent =
    | { type: 'text_delta'; text: string }
    | { type: 'turn_complete'; stop_reason: string | null };

  let text = $state('');
  let streaming = $state(false);
  let ready = $state(false);
  let status = $state('Open the desktop app to stream a mock turn.');

  onMount(() => {
    if (!isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void listen<MockTurnEvent>('cockpit://turn-event', ({ payload }) => {
      if (payload.type === 'text_delta') text += payload.text;
      if (payload.type === 'turn_complete') {
        streaming = false;
        status = 'Mock turn complete';
      }
    }).then((cleanup) => {
      if (disposed) cleanup();
      else {
        unlisten = cleanup;
        ready = true;
        status = 'Ready for a mock turn';
      }
    }).catch((error: unknown) => {
      status = `Could not subscribe: ${String(error)}`;
    });

    return () => {
      disposed = true;
      unlisten?.();
    };
  });

  async function startMockTurn() {
    text = '';
    streaming = true;
    status = 'Streaming mock turn…';
    try {
      await invoke('stream_mock_turn');
    } catch (error: unknown) {
      streaming = false;
      status = `Mock turn failed: ${String(error)}`;
    }
  }
</script>

<svelte:head><title>Cockpit</title><meta name="description" content="Cockpit desktop shell" /></svelte:head>

<div class="grid min-h-screen grid-cols-[220px_minmax(0,1fr)_260px] max-md:grid-cols-[160px_minmax(0,1fr)]">
  <aside class="flex flex-col border-r border-white/10 bg-[#15181d] p-5" aria-label="Workspaces and conversations">
    <h1 class="text-lg font-semibold tracking-tight">Cockpit</h1>
    <p class="mt-1 text-xs text-slate-400">Phase 0 · skeleton</p>
    <h2 class="mt-10 text-xs font-medium uppercase tracking-widest text-slate-500">Conversations</h2>
    <p class="mt-4 text-sm text-slate-400">No conversations yet</p>
  </aside>

  <main class="flex min-w-0 flex-col">
    <header class="flex items-center justify-between border-b border-white/10 px-7 py-5">
      <h2 class="font-medium">Conversation</h2>
      <span class="rounded border border-white/10 px-2 py-1 text-xs text-slate-400">Chat</span>
    </header>
    <section class="flex flex-1 flex-col justify-center px-7 py-12" aria-label="Message stream">
      {#if text}
        <div class="mx-auto w-full max-w-2xl">
          <p class="mb-3 text-xs text-slate-500">Mock assistant</p>
          <p class="whitespace-pre-wrap text-lg leading-relaxed">{text}</p>
        </div>
      {:else}
        <div class="text-center">
          <h3 class="text-xl font-medium">Your conversation starts here</h3>
          <p class="mt-3 text-sm text-slate-400">Stream a mock turn to check the desktop event channel.</p>
        </div>
      {/if}
    </section>
    <footer class="border-t border-white/10 px-7 py-5">
      <button class="rounded-md bg-slate-200 px-4 py-2 text-sm font-medium text-slate-950" disabled={!ready || streaming} onclick={startMockTurn}>
        {streaming ? 'Streaming…' : 'Stream mock turn'}
      </button>
      <p class="mt-3 text-xs text-slate-500" role="status">{status}</p>
    </footer>
  </main>

  <aside class="border-l border-white/10 bg-[#15181d] p-5 max-md:hidden" aria-label="Context drawer">
    <h2 class="text-sm font-medium">Context</h2>
    <p class="mt-5 text-sm leading-relaxed text-slate-400">Subagent and memory inspector placeholder</p>
  </aside>
</div>
