<script lang="ts">
  import SwarmRoles from './SwarmRoles.svelte';
  import { swarmOptions } from '$lib/utils/swarmRoles';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type Board } from '$lib/transport/client';
  let { session, board, close, reload }: {session:string; board:Board; close:()=>void; reload:()=>Promise<boolean>} = $props();
  type Task = {provider:string; total:number; run:string; name:string; model:string; task:string; status:string; used:number; limit:number; updated:string};
  type Progress = {branches:{id:string; title:string; status:string}[]; presets:string[]; tasks:Task[]; changes:{id:string; branch:string}[]};
  type Review = {target?:string; patch?:string; head?:string; approval?:string; undo?:boolean; integrated?:string; reverted?:string};
  let progress = $state<Progress>();
  let preview = $state<Review>();
  let call = $state('');
  let problem = $state('');
  let offline = $state(false);
  let busy = $state(false);
  let prompt = $state('');
  let routing = $state('/swarm ');
  const pins = $derived(swarmOptions(routing).entries);
  const missing = $derived(pins.some(e=>e.name!=='@driver' && !board.roles.some(r=>r.name===e.name)));
  let workers = $state(4);
  let tokens = $state(100000);
  let readonly = $state(true);
  let selected = $state('');
  let preset = $state('');
  let instruction = $state('');
  let target = $state<Task>();
  let active = $derived(cockpit.activeSession);
  const api = <T,>(body:object) => transport.collaborate<T>(session, body);
  $effect(() => {
    const id = session;
    let stopped = false;
    let timer:ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const data = await transport.collaborate<Progress>(id,{action:'progress'});
        data.tasks.sort((a,b)=>b.run.localeCompare(a.run));
        if (!stopped) { progress = data; offline = false; }
      } catch { if (!stopped) offline = true; }
      if (!stopped) timer = setTimeout(poll, 2000);
    }
    void poll();
    return () => { stopped = true; clearTimeout(timer); };
  });
  async function act(fn:()=>Promise<void>) {
    if (busy) return;
    busy = true;
    problem = '';
    try { await fn(); await reload(); }
    catch (e) { problem = String(e); }
    finally { busy = false; }
  }
  async function openSession(id:string) {
    await cockpit.resyncFromDaemon();
    close();
    cockpit.selectSession(id);
  }
  function branch(background:boolean) {
    void act(async () => {
      const {id} = await api<{id:string}>(background ? {
        action:'background',workers,tokens,turn:{provider_id:active.active_provider,model_id:active.active_model,
          mode:active.mode,user_text:routing + (readonly ? '--read-only ' : '') + '-- ' + prompt.trim()}
      } : {action:'branch'});
      if (background) { prompt = ''; routing = '/swarm '; await cockpit.resyncFromDaemon(); }
      else await openSession(id);
    });
  }
  function review(id:string,approval?:string,undo?:string) {
    void act(async () => {
      call = id;
      preview = undefined;
      preview = await api<Review>({action:'review', call, approval, undo});
    });
  }
  function download() {
    const messages = active.messages.map(m => '## ' + m.role + ' · ' + [m.provider_id,m.model_id,m.created_at].filter(Boolean).join(' / ') + '\n\n' + m.content_md);
    const notes = [...board.cards].reverse().map(c => '### ' + (c.agent || 'Note') + ' · ' + c.created_at + '\n\n' + c.prompt + '\n\n' + (c.answer || ''));
    const url = URL.createObjectURL(new Blob([['# ' + active.title,...messages,'## Board',...notes].join('\n\n')],{type:'text/markdown'}));
    const a = document.createElement('a');
    a.href = url; a.download = 'cockpit-' + session + '.md'; a.click();
    setTimeout(() => URL.revokeObjectURL(url),30000);
  }
</script>
<section class="grid gap-3 rounded-[var(--radius-panel)] border border-[var(--line)] p-3">
  <div class="flex flex-wrap items-center gap-2">
    <strong>Session</strong>
    <button disabled={busy || active.status==='streaming'} onclick={()=>branch(false)}>Branch conversation</button>
    <button onclick={download}>Export Markdown</button>
    {#each progress?.branches ?? [] as link}
      <button onclick={()=>act(()=>openSession(link.id))}>{link.title} · {link.status}</button>
    {/each}
  </div>
  <details>
    <summary>Run a background swarm · {active.active_provider} / {active.active_model}</summary>
    {#key session}
      <SwarmRoles roles={board.roles} bind:command={routing} driver={active.active_model ?? ''}/>
    {/key}
    {#if missing}
      <button onclick={()=>routing='/swarm '}>Clear unavailable roles</button>
    {/if}
    <textarea class="w-full" rows="2" aria-label="Background assignment" bind:value={prompt} placeholder="Assignment"></textarea>
    <div class="flex flex-wrap items-center gap-2">
      <label>Max workers <input type="number" min="2" max="16" bind:value={workers}/></label>
      <label>Reported team tokens <input type="number" min="1" bind:value={tokens}/></label>
      <p class="w-full text-[var(--text-secondary)]">New assignments stop when reported usage reaches this threshold. Running calls can exceed it and leave reviews unfinished.</p>
      <label><input type="checkbox" bind:checked={readonly} disabled={active.mode==='chat'}/> Read only</label>
      {#if !readonly && active.mode==='work'}<p>Pending diffs shared with review providers</p>{/if}
      <button disabled={busy || missing || !prompt.trim() || !active.active_model || !active.active_provider || active.status==='streaming'} onclick={()=>branch(true)}>Start in background</button>
    </div>
  </details>
  <details>
    <summary>Team presets</summary>
    <div class="flex flex-wrap gap-2">
      <input aria-label="New preset" placeholder="Team name" bind:value={preset}/>
      <button disabled={busy || !preset.trim() || !board.roles.length} onclick={()=>act(async()=>{await api({action:'preset',save:true,name:preset.trim()});preset='';})}>Save current roles</button>
      <select aria-label="Saved teams" bind:value={selected}><option value="">Select team</option>
        {#each progress?.presets ?? [] as name}<option value={name}>{name}</option>{/each}
      </select>
      <button disabled={busy || !selected} onclick={()=>act(async()=>{await api({action:'preset',save:false,name:selected});cockpit.boardRevision++;})}>Replace roles with preset</button>
    </div>
  </details>
  {#if progress?.tasks.length}
    <strong>Assignments</strong>
    {#each progress.tasks as t, index}
      {#if progress.tasks.findIndex(other=>other.run===t.run)===index}
        <strong>Run {t.run.slice(-8)} · {t.total}{t.limit ? ' / ' + t.limit : ''} reported tokens</strong>
      {/if}
      <div class="flex flex-wrap items-center gap-2">
        <span title={t.run}>@{t.name} · {t.provider} / {t.model} · {t.status} · {t.used} tokens</span>
        <span class="min-w-24 flex-1 truncate" title={t.task}>{t.task}</span>
        {#if t.status==='running'}
          <button disabled={busy} onclick={()=>act(async()=>{await api({action:'stop',run:t.run,name:t.name});})}>Stop @{t.name}</button>
        {:else if !['stopping','budget'].includes(t.status)}
          <button onclick={()=>{target=t;instruction='';}}>Wake @{t.name}</button>
        {/if}
      </div>
    {/each}
    {#if target}
      {@const worker = target}
      <label>New instruction for @{worker.name} · {worker.model}<textarea class="w-full" bind:value={instruction}></textarea></label>
      <div><button disabled={busy || !instruction.trim()} onclick={()=>act(async()=>{await api({action:'wake',run:worker.run,name:worker.name,instruction});target=undefined;})}>Send follow-up</button>
      <button onclick={()=>target=undefined}>Cancel</button></div>
    {/if}
  {/if}
  {#if progress?.changes.length}
    <strong>Pending worktrees</strong>
    {#each progress.changes as change}
      <button disabled={busy} onclick={()=>review(change.id)}>Review {change.branch}</button>
    {/each}
    {#if preview?.patch !== undefined}
      <strong>Target {preview.target} · {preview.head?.slice(0,10)}</strong>
      <pre class="max-h-80 overflow-auto">{preview.patch || 'No changes to integrate.'}</pre>
      {#if preview.patch}<button disabled={busy} onclick={()=>review(call,preview?.approval)}>Create checkpoint and integrate reviewed diff</button>{/if}
    {/if}
    {#if preview?.integrated || preview?.undo}
      <button disabled={busy} onclick={()=>review(call,undefined,preview?.integrated || preview?.head)}>Revert integration {preview.integrated || preview.head}</button>
    {/if}
    {#if preview?.reverted}Reverted in {preview.reverted}{/if}
  {/if}
  <details>
    <summary>Board timeline · {board.cards.length}</summary>
    <div class="max-h-64 overflow-auto">
      {#each [...board.cards].reverse() as c}
        <article><strong>{c.created_at} · {c.agent || 'Note'} · {c.status}</strong>
          <p>{c.prompt}</p>
          {#each progress?.tasks ?? [] as t}
            {#if c.prompt.split(/\s+/).includes('@'+t.name)}
              <button onclick={()=>{target=t;instruction=c.prompt;}}>Prepare follow-up for @{t.name} · {t.model}</button>
            {/if}
          {/each}
          {#if c.answer}<p>{c.answer}</p>{/if}
        </article>
      {/each}
    </div>
  </details>
  {#if offline || problem}<p role="alert">{problem || 'Unable to refresh assignments.'}</p>{/if}
</section>
<style>
  summary { cursor:pointer; font-weight:600; margin-block:0.35rem }
  p,article { margin-block:0.6rem; white-space:pre-wrap; overflow-wrap:anywhere }
  button,input,select,textarea { padding:0.45rem 0.65rem; background:var(--bg-surface); border:1px solid var(--border-subtle); border-radius:var(--radius-ctrl) }
  button:hover { background:var(--bg-hover) }
  button:disabled { opacity:0.5 }
  input[type=number] { width:7rem }
  [role=alert] { color:var(--accent-amber) }
</style>
