<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  let { draft }: { draft:string } = $props();
  let dialog:HTMLDialogElement;
  let snapshot = $state<Awaited<ReturnType<typeof transport.previewContext>>>();
  let error = $state('');
  let title = $state('');
  let text = $state('');
  async function inspect() {
    const s = cockpit.activeSession;
    title = cockpit.activeProvider.name + ' / ' + s.active_model;
    snapshot = undefined;
    error = '';
    text = draft.trim();
    dialog.showModal();
    try {
      snapshot = await transport.previewContext(s.id, {
        provider_id:s.active_provider, model_id:s.active_model, mode:s.mode, user_text:text
      });
    } catch(e) { error = String(e); }
  }
</script>
<button class="rounded-md px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]" onclick={inspect} title="Inspect outgoing driver context without calling a model">Context</button>
<dialog bind:this={dialog} aria-label="Driver context" class="m-auto max-h-[85vh] w-[min(90vw,720px)] rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-5 text-xs text-[var(--text-primary)] backdrop:bg-black/50">
  <div class="mb-3 flex justify-between gap-3"><strong class="text-sm">Driver context · {title}</strong><button onclick={() => dialog.close()}>Close</button></div>
  {#if snapshot}
    <p class="mb-3 text-[var(--text-secondary)]">Snapshot of Cockpit’s outgoing text. Excludes attachments, tool schemas, generated worker briefs and any context retained by the provider.</p>
    <div class="space-y-3">
      {#if snapshot.history_truncated}
        <p role="status" class="border-l-2 border-[var(--accent-blue)] pl-3">
          {snapshot.history.length ? 'Earlier messages were left out of this handoff.' : 'The latest message is too long to include. No history will be sent.'}
          Cockpit sends up to 40 messages or 100,000 characters. Add any missing details to your draft.
        </p>
      {/if}
      <details>
        <summary class="cursor-pointer font-semibold">History · {snapshot.history.length} messages {snapshot.synced ? 'since #' + snapshot.synced : ''}</summary>
        {#each snapshot.history as item}
          <p class="mt-2 font-semibold text-[var(--accent-blue)]">{item.role}</p>
          <p class="whitespace-pre-wrap break-words">{item.content}</p>
        {/each}
      </details>
      <details open>
        <summary class="cursor-pointer font-semibold">Memory · adviser sharing {snapshot.share ? 'on' : 'off'}</summary>
        <p class="mt-2 whitespace-pre-wrap break-words">{snapshot.memory || 'No excerpts selected.'}</p>
      </details>
      <details>
        <summary class="cursor-pointer font-semibold">Assigned roles · {snapshot.roles.length}</summary>
        {#each snapshot.roles as r}<p class="mt-2 break-words"><strong>{r.name} · {r.provider} / {r.model}</strong> {r.instructions}</p>{/each}
      </details>
      <p class="font-semibold">Draft</p>
      <p class="whitespace-pre-wrap break-words">{text || 'Empty'}</p>
    </div>
  {:else}<p>{error || 'Reading session…'}</p>{/if}
</dialog>
