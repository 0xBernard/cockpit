<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type TeamPreview } from '$lib/transport/client';

  let { session, initial, close, applied }: {
    session: string; initial: string; close: () => void; applied: () => void;
  } = $props();

  const choices = $derived(cockpit.providers
    .filter(p => ['READY', 'UNVERIFIED'].includes(cockpit.providerStatus(p)))
    .flatMap(p => p.models.map(m => ({ provider: p.id, model: m.model_id, label: p.name + ' / ' + m.display_name }))));
  let selected = $state('');
  const planner = $derived(choices.find(c => JSON.stringify([c.provider, c.model]) === selected));
  let goal = $state('');
  let preview = $state<TeamPreview>();
  let planning = $state(false);
  let applying = $state(false);
  let problem = $state('');
  let container: HTMLElement;
  const controller = new AbortController();
  onMount(() => {
    goal = initial;
    selected = JSON.stringify([cockpit.activeSession.active_provider, cockpit.activeSession.active_model]);
    container.scrollIntoView({ block: 'nearest' });
    if (goal && planner) void generate();
    else container.querySelector('textarea')?.focus();
    return () => controller.abort();
  });

  async function generate() {
    if (!planner || planning || applying || !goal.trim() || cockpit.activeSession.id !== session) return;
    planning = true;
    problem = '';
    preview = undefined;
    const target = { provider: planner.provider, model: planner.model };
    try {
      preview = await transport.previewTeam(session, target, goal.trim(), controller.signal);
    } catch (error) {
      problem = String(error);
    } finally {
      planning = false;
    }
  }

  async function apply() {
    if (applying || !preview || session !== preview.session || cockpit.activeSession.id !== session) return;
    applying = true;
    problem = '';
    const selected = preview;
    try {
      await transport.applyTeam(selected);
      const driver = selected.changes.driver;
      if (driver) cockpit.reflectModel(session, driver.provider, driver.model);
      cockpit.boardRevision++;
      cockpit.pushToast('Team saved for this chat.', 'success');
      applied();
    } catch (error) {
      problem = String(error);
    } finally {
      applying = false;
    }
  }
</script>

<section bind:this={container} aria-label="Auto-configure team" class="space-y-3 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4">
  <div class="flex items-center justify-between gap-3">
    <strong class="text-sm">Configure this chat</strong>
    <button disabled={applying} onclick={close}>Cancel</button>
  </div>
  <label class="flex items-center gap-2">Planner
    <select class="min-w-0 max-w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-input)] p-2"
      disabled={planning || applying} bind:value={selected} onchange={() => { preview = undefined; problem = ''; }}>
      <option value="">Choose an available model</option>
      {#each choices as choice}
        <option value={JSON.stringify([choice.provider, choice.model])}>{choice.label}</option>
      {/each}
    </select>
  </label>
  <textarea aria-label="Team request" class="w-full resize-y rounded-lg border border-[var(--border-strong)] bg-[var(--bg-input)] p-2"
    rows="3" maxlength="4000" disabled={planning || applying} bind:value={goal}
    oninput={() => { preview = undefined; problem = ''; }}
    placeholder="Give me a Rust developer, a UI designer and an independent QA verifier. Use Go models for the workers."></textarea>
  <p class="text-[var(--text-secondary)]">
    The planner will see this request, the available models and current assignments.
    One planning call may incur usage. Apply saves changes for this chat without launching workers.
  </p>
  {#if preview}
    <div class="divide-y divide-[var(--line)]" aria-live="polite">
      {#if preview.changes.driver}
        <p class="py-2"><strong>Switch driver</strong> · {preview.changes.driver.provider} / {preview.changes.driver.model}</p>
      {/if}
      {#each preview.changes.roles as role (role.name)}
        <div class="space-y-1.5 break-words py-2">
          <div class="flex flex-wrap items-center gap-2">
            <span class="text-[var(--accent-blue)]">{preview.expected.some(r => r.name === role.name) ? 'Update' : 'Add'}</span>
            <strong>{role.name}</strong> · {role.provider} / {role.model}
          </div>
          <p class="whitespace-pre-wrap text-[var(--text-secondary)]">{role.instructions}</p>
          <div class="flex flex-wrap items-center gap-3 text-xs">
            <label class="flex items-center gap-1.5">
              <span>Workspace access</span>
              <select
                aria-label={`Workspace access for ${role.name}`}
                value={role.workspace_access ?? 'none'}
                onchange={(e) => {
                  role.workspace_access = e.currentTarget.value as 'none' | 'read_only' | 'workspace_write';
                }}
                class="rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs"
              >
                <option value="none">none</option>
                <option value="read_only">read_only</option>
                <option value="workspace_write">workspace_write</option>
              </select>
            </label>
            <label class="flex items-center gap-1.5">
              <span>Profile</span>
              <select
                aria-label={`Permission profile for ${role.name}`}
                value={role.permission_profile ?? ''}
                onchange={(e) => {
                  role.permission_profile = e.currentTarget.value || null;
                }}
                class="rounded border border-[var(--border-strong)] bg-[var(--bg-input)] px-1.5 py-0.5 text-xs"
              >
                <option value="">Default</option>
                {#each Object.keys(cockpit.permissionProfiles).length ? Object.keys(cockpit.permissionProfiles) : ['read_only', 'workspace_edit_supervised', 'workspace_full', 'yolo'] as pKey}
                  <option value={pKey}>{pKey}</option>
                {/each}
              </select>
            </label>
          </div>
        </div>
      {/each}
      {#each preview.changes.remove as name}
        <p class="py-2 text-[var(--accent-red)]">Remove {name}</p>
      {/each}
    </div>
  {/if}
  {#if problem}<p role="alert" class="text-[var(--accent-red)]">{problem}</p>{/if}
  <div class="flex gap-2">
    <button disabled={!planner || !goal.trim() || applying || planning} onclick={generate}>
      {planning ? 'Planning…' : preview ? 'Regenerate' : 'Preview team'}
    </button>
    {#if preview}
      <button class="primary" disabled={applying} onclick={apply}>{applying ? 'Saving…' : 'Apply changes'}</button>
    {/if}
  </div>
</section>

<style>
  button { border: 1px solid var(--border-strong); border-radius: .5rem; padding: .45rem .8rem }
  button:hover { background: var(--bg-hover) }
  button.primary { background: var(--btn-primary-bg); color: var(--btn-primary-text) }
  button:disabled { opacity: .5 }
</style>
