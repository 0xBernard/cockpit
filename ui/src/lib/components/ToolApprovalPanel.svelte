<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ToolApproval, ToolDecision } from '$lib/transport/client';
  import Icon from './Icon.svelte';

  let requests = $derived(cockpit.toolApprovals.filter(p => p.session_id === cockpit.activeSession.id));
  let pending = $state('');

  async function answer(request: ToolApproval, decision: ToolDecision) {
    if (pending) return;
    pending = request.id;
    try {
      await cockpit.answerApproval(request, decision);
    } finally {
      pending = '';
    }
  }
</script>

{#if requests.length}
  {@const request = requests[0]}
  {@const {title, kind, ...details} = request.action}
  {#key request.id}
    <section aria-label="Tool approval" class="mb-2 rounded-[var(--radius-panel)] border border-[var(--accent-amber-border)] bg-[var(--bg-surface)] p-3 text-xs">
      <div class="flex items-center gap-2 text-[var(--accent-amber-badge)]" role="status">
        <Icon name="shield" size={14} />
        <strong>Approval needed{requests.length > 1 ? ' (' + requests.length + ' pending)' : ''}</strong>
        <span class="mc-mono">{String(kind ?? 'tool')}</span>
      </div>
      <div class="my-2 max-h-[25vh] overflow-auto break-words">
        <strong class="whitespace-pre-wrap">{String(title ?? 'Tool request')}</strong>
        {#if Object.keys(details).length}
          <pre class="mc-mono mt-1 whitespace-pre-wrap text-[11px] text-[var(--text-secondary)]">{JSON.stringify(details, null, 2)}</pre>
        {/if}
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <button type="button" disabled={!!pending} onclick={() => answer(request, 'once')}
          class="rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3 py-1.5 text-[var(--btn-primary-text)]">Allow once</button>
        {#if request.can_remember}
          <button type="button" disabled={!!pending} onclick={() => answer(request, 'always')}
            class="rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] px-3 py-1.5 hover:bg-[var(--bg-hover)]">Always allow in this chat</button>
        {/if}
        <button type="button" disabled={!!pending} onclick={() => answer(request, 'deny')}
          class="ml-auto px-2 py-1.5 text-[var(--accent-red)] hover:underline">Deny</button>
      </div>
      {#if request.can_remember}
        <p class="mt-2 text-[11px] text-[var(--text-muted)]">Always applies only to this action with the same inputs.</p>
      {/if}
    </section>
  {/key}
{/if}
