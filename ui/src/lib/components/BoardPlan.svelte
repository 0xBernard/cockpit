<script lang="ts">
  import { tick } from 'svelte';
  import { transport, type Board, type BoardPin, type BoardSnapshot, type PlanTask } from '$lib/transport/client';
  import { formatRelativeTime, triggerDownload } from '$lib/utils/format';

  let {session,board,assigned,saving,refresh}:{
    session:string; board:Board; assigned:string; saving:boolean;
    refresh:(edit?:object,plan?:boolean)=>Promise<boolean>
  }=$props();
  const tasks=$derived(board.tasks ?? []);
  const files=$derived(board.artifacts ?? []);
  const done=$derived(tasks.filter(t=>t.status==='done').length);
  const planEnabled=$derived(board.tasks !== undefined);
  let editing=$state(false);
  let original=$state<PlanTask>();
  let title=$state('');
  let brief=$state('');
  let role=$state('');
  let depends=$state<string[]>([]);
  let input=$state<BoardPin|null>(null);
  let confirm=$state('');
  let feedback=$state('');
  let pin=$state<BoardPin>();
  let snapshot=$state<BoardSnapshot>();
  let text=$state<string>();
  let removing=$state(false);
  let error=$state('');
  let editor=$state<HTMLFormElement>();
  let viewer=$state<HTMLElement>();
  let seq=0;
  const file=$derived(files.find(f=>f.card_id===pin?.id));
  const owner=$derived(tasks.find(t=>t.id===pin?.id));
  const latest=$derived(file && pin && (file.version ?? 1)===pin.version);

  function byId(id:string){return tasks.find(t=>t.id===id)}
  function artifact(id:string){return files.find(f=>f.card_id===id)}
  function needs(t:PlanTask){return t.depends.filter(id=>!byId(id)?.approved)}
  function label(t:PlanTask){
    if (t.status==='done') return 'Approved';
    if (t.status==='review') return 'In review';
    if (t.status==='running') return 'Running';
    if (t.status==='failed') return 'Failed';
    return needs(t).length ? 'Blocked' : 'Ready';
  }
  export async function draft(prompt='', task?:PlanTask, source:BoardPin|null=null){
    if(editing){editor?.scrollIntoView({block:'nearest'});return}
    original=task;
    title=task?.title ?? prompt.trim().split('\n')[0].slice(0,80);
    brief=task?.brief ?? prompt;
    role=task?.role ?? assigned;
    depends=[...(task?.depends ?? [])];
    input=task?.input ?? source;
    editing=true;
    confirm='';
    await tick();
    editor?.scrollIntoView({block:'nearest'});
    editor?.querySelector('input')?.focus();
  }
  async function save(){
    if(await refresh({op:'save',id:original?.id ?? null,revision:original?.revision ?? 0,
      title,brief,role,depends,input},true))editing=false;
  }
  async function send(t:PlanTask){
    const expected=board.roles.find(r=>r.name===t.role);
    if(!expected)return;
    const version=t.status==='review'?pin?.version:0;
    if(await refresh({op:'send',id:t.id,revision:t.revision,expected,version,feedback:t.status==='review'?feedback:null},true)){
      confirm='';feedback='';if(pin?.id===t.id)pin=undefined;
    }
  }
  export async function showArtifact(id:string,version?:number){
    if(text!==undefined){viewer?.scrollIntoView({block:'nearest'});return}
    const token=++seq;
    await tick();
    const source=artifact(id);
    if(!source || token!==seq)return;
    const target={id,version:version ?? source.version ?? 1};
    pin=target; snapshot=undefined; text=undefined; removing=false; feedback=''; error='';
    try {
      const result=planEnabled ? await transport.boardVersion(session,target)
        : {...source,body:await transport.boardArtifact(session,id)};
      if(token===seq)snapshot=result;
    }catch(e){if(token===seq)error=String(e)}
    await tick();
    if(token===seq)viewer?.scrollIntoView({block:'nearest'});
  }
  async function revise(){
    if(!pin || !text?.trim())return;
    const id=pin.id;
    if(await refresh({op:'revise',...pin,body:text},true)){text=undefined;await showArtifact(id)}
  }
  async function approve(t:PlanTask){
    if(!pin || !latest || !snapshot)return;
    if(await refresh({op:'approve',id:t.id,revision:t.revision,version:pin.version},true))feedback='';
  }
</script>

{#if planEnabled}
  <section aria-label="Plan" class="panel">
    <div class="row">
      <h3>Plan</h3>
      {#if tasks.length}
        <progress value={done} max={tasks.length} aria-label="Approved tasks"></progress>
        <span class="meta">{done} of {tasks.length} approved</span>
      {/if}
      <button class="primary ml-auto" disabled={editing || saving} onclick={()=>draft()}>+ Add task</button>
    </div>
    {#if !tasks.length && !editing}
      <p class="meta">Assign tasks to roles and choose which approved outputs they receive. You decide when to send each task.</p>
    {/if}
    {#if editing}
      <form bind:this={editor} class="editor" onsubmit={e=>{e.preventDefault();void save()}}>
        <div class="row">
          <input class="flex-1" aria-label="Task title" placeholder="Task title" required maxlength="120" bind:value={title}/>
          <select aria-label="Task role" bind:value={role} required>
            <option value="">Choose role</option>
            {#each board.roles as r}<option value={r.name}>{r.name} · {r.model}</option>{/each}
          </select>
        </div>
        {#if !board.roles.length}<p class="meta">Use Assign role above to add your first adviser.</p>{/if}
        <textarea aria-label="Task brief" rows="3" required maxlength="8000" placeholder="What should this role deliver?" bind:value={brief}></textarea>
        {#if tasks.some(t=>t.id!==original?.id)}
          <fieldset>
            <legend class="meta">Wait for approval and include these outputs</legend>
            <div class="row">
              {#each tasks.filter(t=>t.id!==original?.id) as t (t.id)}
                <label class="row"><input type="checkbox" value={t.id} bind:group={depends} disabled={t.id===input?.id}/>{t.title} · {t.role}</label>
              {/each}
            </div>
          </fieldset>
        {/if}
        {#if input}
          <div class="row">Pinned input · {artifact(input.id)?.title} v{input.version}
            <button type="button" onclick={()=>input=null}>Detach</button>
          </div>
        {:else if files.length}
          <p class="meta">To include a specific version, open an artifact below and choose Attach to task.</p>
        {/if}
        <div class="row">
          <button class="primary" disabled={saving || !title.trim() || !brief.trim() || !board.roles.some(r=>r.name===role)}>Save task</button>
          <button type="button" onclick={()=>editing=false}>Cancel</button>
        </div>
      </form>
    {/if}
    <ol class="divide-y divide-[var(--border-subtle)]">
      {#each tasks as t,i (t.id)}
        {@const target=board.roles.find(r=>r.name===t.role)}
        {@const pending=t.status==='draft' || t.status==='failed'}
        <li class="py-3">
          <div class="row">
            <span class="meta">{String(i+1).padStart(2,'0')}</span>
            <strong class="min-w-0 break-words">{t.title}</strong>
            <span class="meta">{t.role}</span>
            <span class="state" class:good={!!t.approved} class:warn={!!t.error || label(t)==='Blocked'}>{label(t)}</span>
            <div class="row ml-auto">
              {#if pending}
                <button disabled={saving || editing} onclick={()=>draft('',t)}>Edit</button>
                <button disabled={saving || editing || !!needs(t).length || !target} class="primary" onclick={()=>confirm=JSON.stringify([t,target])}>{t.error?'Retry':'Send'}…</button>
              {:else if artifact(t.id)}
                <button class:primary={t.status==='review'} onclick={()=>showArtifact(t.id)}>{t.approved?'Open':'Review'} v{artifact(t.id)?.version}</button>
              {/if}
            </div>
          </div>
          <p class="brief">{t.brief}</p>
          <div class="row meta">
            {#each t.depends as id}
              {@const dep=byId(id)}
              {#if dep?.approved}<button onclick={()=>showArtifact(id,dep.approved ?? undefined)}>{dep.title} v{dep.approved}</button>
              {:else}<span>Waiting for {dep?.title}</span>{/if}
            {/each}
            {#if t.input}
              {@const ref=t.input}
              <button onclick={()=>showArtifact(ref.id,ref.version)}>{artifact(ref.id)?.title} v{ref.version}</button>
            {/if}
          </div>
          {#if t.error}<p role="alert" class="warn">{t.error}</p>{/if}
          {#if pending && !target}<p class="warn">Assign {t.role} or choose another role.</p>{/if}
          {#if pending && confirm===JSON.stringify([t,target]) && target}
            <div class="editor">
              <p>Send this brief and the listed inputs to <strong>{target.name} · {target.provider} / {target.model}</strong>?</p>
              <p class="meta">Starts a fresh consultation. Adviser memory settings and provider charges apply.</p>
              <div class="row">
                <button class="primary" disabled={saving || !!needs(t).length} onclick={()=>send(t)}>Send to {t.role}</button>
                <button onclick={()=>confirm=''}>Cancel</button>
              </div>
            </div>
          {/if}
          {#if editing && original?.id===t.id}
            <button class="warn" disabled={saving} onclick={async()=>{
              if(await refresh({op:'delete',id:t.id,revision:original?.revision},true))editing=false;
            }}>Remove pending task</button>
          {/if}
        </li>
      {/each}
    </ol>
  </section>
{/if}

<section class="panel" aria-label="Saved artifacts">
  <h3>Artifacts · {files.length}</h3>
  {#if !files.length}<p class="meta">Save notes or results here. Task outputs appear here automatically. Saved text stays out of wiki recall.</p>{/if}
  <div class="row max-h-28 overflow-y-auto">
    {#each files as f (f.card_id)}
      <button class="max-w-full truncate" class:primary={pin?.id===f.card_id} onclick={()=>showArtifact(f.card_id)}>{f.title} · v{f.version ?? 1}</button>
    {/each}
  </div>
  {#if file && pin}
    {@const id=pin.id}
    <section bind:this={viewer} class="editor" aria-label="Artifact review">
      <div class="row">
        <strong>{file.title}</strong>
        {#if planEnabled}
          <select aria-label="Version" disabled={text!==undefined || saving} value={pin.version} onchange={e=>showArtifact(id,Number(e.currentTarget.value))}>
            {#each Array.from({length:file.version ?? 1},(_,i)=>(file?.version ?? 1)-i) as v}
              <option value={v}>v{v}{v===file.version?' · latest':''}</option>
            {/each}
          </select>
        {/if}
        {#if snapshot}<span class="meta">{snapshot.agent ?? 'Note'} {snapshot.model ?? ''} · {formatRelativeTime(snapshot.saved_at)}</span>{/if}
        <button class="ml-auto" disabled={text!==undefined} onclick={()=>pin=undefined}>Close preview</button>
      </div>
      {#if error}<p class="warn">{error}</p>
      {:else if snapshot}
        {#if text!==undefined}
          <textarea rows="10" aria-label="Edit Markdown" bind:value={text}></textarea>
          <div class="row">
            <button class="primary" disabled={saving || !text.trim() || text===snapshot.body} onclick={revise}>Save new version</button>
            <button onclick={()=>text=undefined}>Cancel edit</button>
          </div>
        {:else}
          <pre class="max-h-72 overflow-auto whitespace-pre-wrap break-words">{snapshot.body}</pre>
          <div class="row">
            <button onclick={()=>snapshot && triggerDownload('cockpit-'+id+'-v'+pin?.version+'.md',snapshot.body,'text/markdown')}>Export Markdown</button>
            {#if planEnabled && latest && (!owner || owner.status==='review')}
              <button onclick={()=>text=snapshot?.body}>Edit Markdown</button>
            {/if}
            {#if planEnabled && (!owner || owner.approved)}
              {#if editing}
                <button disabled={depends.includes(id) || !!input} onclick={()=>{input=pin ?? null; editor?.scrollIntoView({block:'nearest'})}}>Attach to task</button>
              {:else}
                <button class="primary" onclick={()=>draft('',undefined,pin)}>Hand off v{pin.version}…</button>
              {/if}
            {/if}
            {#if !owner && !tasks.some(t=>t.input?.id===id)}
              {#if removing}
                <button disabled={saving} onclick={async()=>{if(await refresh({action:'remove_artifact',id}))pin=undefined}}>Delete all versions</button>
                <button onclick={()=>removing=false}>Cancel</button>
              {:else}<button onclick={()=>removing=true}>Remove…</button>{/if}
            {/if}
          </div>
          {#if owner?.status==='review' && latest}
            {@const task=owner}
            {@const target=board.roles.find(r=>r.name===task.role)}
            <div class="row">
              <button class="primary" disabled={saving} onclick={()=>approve(task)}>Approve v{pin.version}</button>
              <span class="meta">Locks this version. Dependent tasks still need you to send them.</span>
            </div>
            <div class="row">
              <textarea class="flex-1" aria-label="Revision request" placeholder="What should change?" maxlength="4000" rows="2" bind:value={feedback}></textarea>
              <button disabled={saving || !target || !feedback.trim()} onclick={()=>send(task)}>Request revision · {task.role} / {target?.model ?? 'unassigned'}</button>
            </div>
          {/if}
        {/if}
      {:else}<p>Loading…</p>{/if}
    </section>
  {/if}
</section>

<style>
  .panel,.editor{display:grid;grid-template-columns:minmax(0,1fr);gap:.65rem;padding:.9rem;border:1px solid var(--border-subtle);border-radius:.75rem;background:var(--bg-surface);overflow-wrap:anywhere}
  .editor{background:var(--bg-canvas);margin-top:.5rem}
  .row{display:flex;align-items:center;gap:.45rem;flex-wrap:wrap}
  .meta,.brief{font-size:11px;color:var(--text-secondary)}
  .brief{white-space:pre-wrap;margin:.35rem 0;max-height:8rem;overflow:auto}
  h3{font-weight:600;font-size:13px}
  progress{height:5px;width:100px;accent-color:var(--accent-blue)}
  button,input:not([type=checkbox]),select,textarea{font:inherit;min-width:0;max-width:100%;color:inherit;background:var(--bg-surface);border:1px solid var(--border-strong);border-radius:6px;padding:.45rem .6rem}
  button:hover{background:var(--bg-hover)}
  button:disabled{opacity:.45;cursor:not-allowed}
  button.primary,.state{color:var(--accent-blue);background:var(--accent-blue-soft);border-color:var(--accent-blue)}
  .state{padding:3px 6px;border-radius:4px;font-size:10px;text-transform:uppercase;letter-spacing:.05em}
  .good{color:var(--accent-green);background:transparent}
  .warn{color:var(--accent-amber)}
</style>
