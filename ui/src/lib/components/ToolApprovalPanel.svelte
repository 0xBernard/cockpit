<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ToolApproval, ToolDecision } from '$lib/transport/client';
  import type { PermissionOverride, PolicyAction } from '$lib/types/cockpit';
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

  function inferOverrideKey(action: Record<string, unknown>): keyof PermissionOverride | null {
    const raw = String(action.rule ?? action.category ?? action.kind ?? '').toLowerCase();
    if (raw.includes('shell') || raw.includes('execute')) return 'shell';
    if (raw.includes('network') || raw.includes('fetch')) return 'network';
    if (raw.includes('mcp')) return 'external_mcp';
    if (raw.includes('git_write') || raw.includes('git')) return 'git_write';
    if (raw.includes('delete') || raw.includes('move')) return 'workspace_delete_move';
    return null;
  }

  async function allowCategoryInSession(request: ToolApproval, key: keyof PermissionOverride) {
    if (pending || !cockpit.activeSession.id) return;
    pending = request.id;
    try {
      const existing = cockpit.activeSession.permission_overrides?.overrides ?? {};
      const next: PermissionOverride = { ...existing, [key]: 'allow' as PolicyAction };
      await cockpit.setSessionPermissions(
        cockpit.activeSession.id,
        cockpit.activeSession.permission_profile ?? cockpit.defaultPermissionProfile,
        next
      );
      await cockpit.answerApproval(request, 'once');
    } finally {
      pending = '';
    }
  }
</script>

{#if requests.length}
  {@const request = requests[0]}
  {@const {title, kind, rule, reason, profile, ...details} = request.action}
  {@const overrideKey = inferOverrideKey(request.action)}
  {#key request.id}
    <section aria-label="Tool approval" class="mb-2 rounded-[var(--radius-panel)] border border-[var(--accent-amber-border)] bg-[var(--bg-surface)] p-3 text-xs">
      <div class="flex flex-wrap items-center gap-2 text-[var(--accent-amber-badge)]" role="status">
        <Icon name="shield" size={14} />
        <strong>Approval needed{requests.length > 1 ? ' (' + requests.length + ' pending)' : ''}</strong>
        <span class="mc-mono">{String(kind ?? 'tool')}</span>
        {#if profile || cockpit.activePermissionProfileName}
          <span class="mc-mono rounded border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)]">
            {String(profile ?? cockpit.activePermissionProfileName)}
          </span>
        {/if}
        {#if rule}
          <span class="mc-mono rounded border border-[var(--accent-amber-border)] px-1.5 py-0.5 text-[10px]">
            rule: {String(rule)}
          </span>
        {/if}
      </div>
      {#if reason}
        <p class="mt-1.5 text-[11px] text-[var(--text-secondary)]">{String(reason)}</p>
      {/if}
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
        {#if overrideKey && cockpit.isDesktop}
          <button type="button" disabled={!!pending} onclick={() => allowCategoryInSession(request, overrideKey)}
            class="rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] px-2.5 py-1.5 text-[11px] hover:bg-[var(--bg-hover)]">
            Allow {overrideKey} in session
          </button>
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
