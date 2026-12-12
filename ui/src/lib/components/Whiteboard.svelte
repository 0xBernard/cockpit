<script lang="ts">
  import RunDesk from './RunDesk.svelte';
  import SwarmStatus from './SwarmStatus.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type Board, type BoardCard, type BoardRole } from '$lib/transport/client';
  import { formatRelativeTime } from '$lib/utils/format';

  let {session}: {session:string} = $props();
  let panel: HTMLDialogElement;
  let open = $state(false);
  let board = $state<Board>();
  let problem = $state('');
  let disconnected = $state(false);
  let task = $state('');
  let assigned = $state('');
  let editor = $state(false);
  let name = $state('');
  let target = $state('');
  let instructions = $state('');
  let saving = $state(false);
  let running = $state<string[]>([]);
  let modelOptions = $derived(cockpit.providers.filter(p => p.enabled).flatMap(p =>
    p.models.map(m => ({id: JSON.stringify([p.id,m.model_id]), provider:p.id, model:m.model_id, label:p.name + ' / ' + m.display_name}))));
  let selected = $derived(board?.roles.find(r => r.name === assigned));
  let lanes = $derived([
    {label:'Notes', color:'var(--accent-amber)', empty:'Add a task or a question to get started.', cards:board?.cards.filter(c => c.status === 'note') ?? []},
    {label:'In progress', color:'var(--accent-blue)', empty:'Consultations appear here while they run.',cards:board?.cards.filter(c => c.status === 'running') ?? []},
    {label:'Results', color:'var(--accent-green)', empty:'Completed answers and interrupted calls appear here.', cards:board?.cards.filter(c => !['note','running'].includes(c.status)) ?? []}
  ]);
  $effect(() => {
    if (cockpit.boardRequest === session) {
      cockpit.boardRequest = '';
      open = true;
      panel.showModal();
    }
  });
  let sequence = 0;
  async function refresh(edit?:object) {
    const token = ++sequence;
    if (edit) { saving = true; problem = ''; }
    try {
      const next = await transport.board(session, edit);
      if (sequence === token) { board = next; disconnected = false; }
      if (edit) cockpit.boardRevision++;
      return true;
    } catch(error) {
      if (edit) problem = String(error);
      else disconnected = true;
      return false;
    } finally { if (edit) saving = false; }
  }
  $effect(() => {
    if (!open || !cockpit.isDesktop) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      if (!saving) await refresh();
      if (!stopped) timer = setTimeout(poll, 2000);
    }
    void poll();
    return () => { stopped = true; clearTimeout(timer); };
  });
  function editRole(r?:BoardRole) {
    name = r?.name ?? '';
    target = r ? JSON.stringify([r.provider,r.model]) : '';
    instructions = r?.instructions ?? '';
    editor = true;
  }
  async function saveRole() {
    const t = modelOptions.find(m=>m.id === target);
    if (!t) return;
    if (await refresh({action:'role',role:{name:name.trim(),provider:t.provider,model:t.model,instructions}})) {
      assigned = name.trim();
      editor = false;
    }
  }
  async function send(prompt:string, noteId?:string) {
    const r = selected;
    if (!r || running.includes(r.name) || !prompt.trim()) return;
    running = [...running,r.name];
    problem = '';
    try {
      await cockpit.consult({driver_id:session,provider_id:r.provider,model_id:r.model,agent:r.name,
        user_text:prompt.trim(),session_policy:'continue'},new AbortController().signal);
      if (noteId) await refresh({action:'remove_note',id:noteId});
      else if (task === prompt) task = '';
    } catch(error) {problem = String(error);}
    finally {
      running = running.filter(a=>a!==r.name);
      if (open) await refresh();
    }
  }
  function remember(card:BoardCard) {
    cockpit.wikiDraft = {session, title:card.prompt.replace(/[\[\]\r\n]/g,' ').slice(0,48),
      body:(card.answer || card.prompt) + (card.answer ? '\n\nSource: ' + card.agent + ' · ' + card.model + ' · ' + card.created_at : '\n\nBoard note') + '\nSession ' + session + ' / card ' + card.id + (card.session_id ? ' / thread ' + card.session_id : '')};
    cockpit.rightDrawerOpen = true;
    cockpit.rightDrawerTab = 'memory';
    panel.close();
  }
</script>

<button class="rounded-lg px-2 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]" onclick={() => {open=true;panel.showModal();}}>Board</button>
<dialog bind:this={panel} aria-label="Whiteboard" onclose={() => open = false}
  class="m-auto max-h-[92vh] w-[min(95vw,1180px)] rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-canvas)] text-[var(--text-primary)] shadow-xl backdrop:bg-black/50">
  <header class="flex items-center justify-between gap-3 border-b border-[var(--border-subtle)] px-5 py-4">
    <div class="min-w-0">
      <h2 class="truncate text-base font-semibold">Whiteboard · {cockpit.activeSession.title}</h2>
      <p class="muted">{!cockpit.isDesktop ? 'Desktop connection required' : disconnected ? 'Reconnecting…' : board ? 'Live · Driver ' + board.status + ' · ' + lanes[1].cards.length + ' running' : 'Loading…'}</p>
    </div>
    <button onclick={() => panel.close()}>Close</button>
  </header>
  <div class="space-y-3 p-5 text-xs">
    {#if open && board}
      <RunDesk {session} {board} close={() => panel.close()} reload={() => refresh()} />
    {/if}
    <div class="flex flex-wrap items-center gap-2">
      <strong>Roles</strong>
      {#each board?.roles ?? [] as role (role.name)}
        <button class:active={role.name===assigned} title={role.instructions} onclick={() => assigned=role.name}>{role.name} · {role.model}</button>
      {/each}
      <button disabled={!cockpit.isDesktop} onclick={() => editRole()}>+ Assign role</button>
      {#if selected}<button onclick={() => editRole(selected)}>Edit role</button>{/if}
    </div>
    {#if editor}
      {@const existing = board?.roles.find(r=>r.name===name.trim())}
      <div class="grid gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 sm:grid-cols-2">
        <input aria-label="Role name" placeholder="Role name, e.g. Reviewer" bind:value={name} maxlength="60"/>
        <select aria-label="Assigned model" bind:value={target}>
          <option value="">Choose a model</option>
          {#each modelOptions as m}<option value={m.id}>{m.label}</option>{/each}
        </select>
        <textarea class="sm:col-span-2" rows="2" placeholder="What should this adviser focus on?" aria-label="Role instructions" bind:value={instructions}></textarea>
        <div class="flex flex-wrap gap-2 sm:col-span-2">
          <button class="active" disabled={saving || !name.trim() || !instructions.trim() || !target} onclick={saveRole}>{existing ? 'Update role' : 'Save role'}</button>
          <button onclick={() => editor=false}>Cancel</button>
          {#if existing}
            <button disabled={saving} onclick={async () => {if(await refresh({action:'remove_role',name:existing.name})){editor=false;assigned='';}}}>Unassign</button>
          {/if}
        </div>
      </div>
    {/if}
    <div class="flex flex-wrap items-center gap-2">
      <textarea rows="2" class="min-w-48 flex-1" aria-label="Task" placeholder="Write a task or a follow-up…" bind:value={task}></textarea>
      <button disabled={saving || !task.trim() || !board} onclick={async () => {
        const prompt = task;
        if(await refresh({action:'note',prompt}) && task===prompt)task='';
      }}>Add note</button>
      <button class="active" disabled={!selected || running.includes(assigned) || !task.trim()} onclick={() => send(task)}>Ask {assigned || 'selected role'}</button>
    </div>
    <SwarmStatus expanded />
    <p class="muted">{selected ? selected.instructions : 'Select a role to send a task. Saving a note or assigning a role makes no model calls.'} Advisers receive enabled memory excerpts.</p>
    {#if problem}<p role="alert" class="text-[var(--accent-red)]">{problem}</p>{/if}
    <div class="grid gap-3 md:grid-cols-3">
      {#each lanes as lane}
        <section class="min-h-36 min-w-0 rounded-xl bg-[var(--bg-sidebar)] p-3 md:min-h-72">
          <h3 class="mb-3 flex items-center gap-2 font-semibold">
            <span class="h-2 w-2 rounded-full" style:background={lane.color}></span>
            {lane.label} <span class="muted">{lane.cards.length}</span>
          </h3>
          {#each lane.cards as card (card.id)}
            <article class="mb-3 space-y-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
              <p class="muted break-words">{card.agent ?? 'Note'} · {formatRelativeTime(card.created_at)} {card.model ? '· ' + card.model : ''}</p>
              <p class="max-h-36 overflow-auto leading-relaxed whitespace-pre-wrap break-words">{card.prompt}</p>
              {#if card.status === 'note'}
                <div class="flex flex-wrap gap-1">
                  <button disabled={!selected || running.includes(assigned)} onclick={() => send(card.prompt,card.id)}>Ask {assigned || 'role'}</button>
                  <button onclick={() => remember(card)}>To wiki</button>
                  <button disabled={saving} onclick={() => refresh({action:'remove_note',id:card.id})}>Remove</button>
                </div>
              {:else if card.status === 'running'}
                <span class="text-[var(--accent-blue)]">Working…</span>
              {:else}
                <p class="muted">{card.status} {card.cache_read !== null ? ' · ' + card.cache_read + ' cached' : ''} {card.first_text_ms !== null ? ' · first text ' + card.first_text_ms + ' ms' : ''}</p>
                {#if card.answer}
                  <div class="max-h-60 overflow-auto border-t border-[var(--border-subtle)] pt-2 leading-relaxed whitespace-pre-wrap break-words">{card.answer}</div>
                  <button onclick={() => remember(card)}>Review for wiki</button>
                {/if}
              {/if}
            </article>
          {:else}<p class="muted">{lane.empty}</p>{/each}
        </section>
      {/each}
    </div>
  </div>
</dialog>

<style>
  dialog button, dialog input, dialog select, dialog textarea {
    font-size:.75rem; border:1px solid var(--border-strong); border-radius:.5rem; padding:.5rem .65rem;
    background:var(--bg-surface);color:var(--text-primary);min-width:0;max-width:100%
  }
  dialog button:hover {background:var(--bg-hover)}
  dialog button.active {color:var(--accent-blue);background:var(--accent-blue-soft);border-color:var(--accent-blue)}
  dialog button:disabled {opacity:.45;cursor:not-allowed}
  .muted {font-size:.7rem;line-height:1.5;color:var(--text-secondary)}
</style>
