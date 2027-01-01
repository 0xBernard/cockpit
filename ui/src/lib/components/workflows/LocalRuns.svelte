<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { retiredId } from '$lib/modelPolicy';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type Board } from '$lib/transport/client';
  import type { LocalRun, LocalRunPreview } from '$lib/types/localRuns';
  import type { WorkflowSummary } from '$lib/types/cockpit';
  import Icon from '../Icon.svelte';
  import LocalHistory from './LocalHistory.svelte';
  import {
    dateTime, defaults, editScope, efforts, makeItems, modeLabels, preset, presetKey, readPreset, schedule,
    stackRequest, workflowKey, type Preset, type Source
  } from './localRuns';

  let { onWorkflow }: { onWorkflow: (id: string) => void } = $props();
  let dialog: HTMLDialogElement;
  let content: HTMLElement;
  let filePicker = $state<HTMLInputElement>();
  let history = $state(false);
  let opened = $state(false);
  let busy = $state(false);
  let error = $state('');
  let preview = $state<LocalRunPreview>();
  let latest = $state<LocalRun>();
  let workspace = $state('');
  let sources = $state<Source[]>([{ title: '', text: '' }]);
  let workflows = $state<WorkflowSummary[]>([]);
  let choice = $state('');
  let loading = $state(false);
  let listError = $state('');
  const workflow = $derived(workflows.find(w => workflowKey(w) === choice));
  let later = $state(false);
  let start = $state('');
  let last = $state('');
  let stop = $state('');
  let presets = $state<Preset[]>([]);
  let presetName = $state('');
  const exists = $derived(presets.some(p => p.name === presetName.trim()));
  let board = $state<Board>();
  let boardSession = $state('');
  let zone = $state('');
  let settings = $state(defaults());
  let externalTaskId = $state('');
  const providers = $derived(cockpit.providers.filter(p => p.enabled));
  const provider = $derived(providers.find(p => p.id === settings.provider_id));
  const models = $derived([...new Set([...(provider?.model_catalog ?? []),
    ...(provider?.models ?? []).map(m => m.model_id)])].filter(m => m && m !== 'default'));
  const readOnly = $derived(settings.mode === 'read_only');
  const mapping = $derived(settings.mapping);
  const project = $derived(cockpit.workspaces.find(w => w.id === workspace));
  let saved = $state('');
  // An acknowledgement may be lost after dispatch. Retries always carry the original key.
  let submitted = $state<{ digest: string; key: string }>();
  let unresolved = $derived(submitted && submitted.digest === preview?.digest);

  $effect(() => {
    if (!opened || history || preview || !workspace) return;
    let current = true;
    loading = true;
    listError = '';
    workflows = [];
    transport.listWorkflows(workspace).then(rows => {
      if (current) workflows = rows;
    }).catch(e => {
      if (current) listError = String(e);
    }).finally(() => { if (current) loading = false; });
    return () => { current = false; };
  });

  onMount(() => {
    zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    try {
      const stored = JSON.parse(localStorage.getItem(presetKey) ?? '[]') as Preset[];
      presets = stored.map(p => readPreset(p.name, p.settings));
    } catch { error = 'Could not load personal presets on this device.'; }
  });

  function open(showHistory: boolean) {
    if (busy) return;
    if (!workspace) workspace = cockpit.activeWorkspace?.id ?? cockpit.workspaces[0]?.id ?? '';
    history = showHistory;
    opened = true;
    if (!dialog.open) dialog.showModal();
    content.scrollTop = 0;
  }

  function updatePresets(remove: boolean) {
    try {
      const options = presets.filter(p => p.name !== presetName.trim());
      if (!remove) {
        editScope(settings);
        options.push(preset(presetName, settings));
      }
      localStorage.setItem(presetKey, JSON.stringify(options));
      presets = options;
      saved = remove ? 'Preset deleted.' : 'Saved on this device.';
      presetName = remove ? '' : presetName.trim();
      error = '';
    } catch (e) { error = String(e); }
  }

  function applyPreset(name: string) {
    const selected = presets.find(p => p.name === name);
    settings = selected ? readPreset(name, selected.settings).settings : defaults();
    presetName = name;
    error = retiredId(settings.provider_id) || retiredId(settings.model_id)
      ? 'This preset needs a replacement. Select a supported provider and model, then update the preset.' : '';
  }

  function append(items: Source[]) {
    if (sources.length === 1 && !sources[0].text && !sources[0].title) sources = items;
    else sources.push(...items);
  }

  async function addFiles() {
    if (!filePicker) return;
    const files = [...(filePicker.files ?? [])];
    filePicker.value = '';
    if (!files.length || busy) return;
    busy = true;
    error = '';
    try {
      if (files.length > 32 || files.reduce((n,f) => n + f.size, 0) > 256 * 1024)
        throw Error('Choose at most 32 small text files under 256 KiB in total.');
      const items = await Promise.all(files.map(async file => ({
        title: file.name, text: new TextDecoder('utf-8', {fatal:true}).decode(await file.arrayBuffer())
      })));
      if (items.some(i => i.text.includes('\0'))) throw Error('Choose UTF-8 text files.');
      append(items);
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function fromBoard() {
    if (board) { board = undefined; return; }
    busy = true;
    error = '';
    boardSession = cockpit.activeSessionId;
    try { board = await transport.board(boardSession); }
    catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function addVersion(id: string, version: number, title: string) {
    busy = true;
    error = '';
    try {
      const record = await transport.boardVersion(boardSession,{ id, version });
      append([{ title: title + ' · v' + version, text: record.body }]);
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  function materialize() {
    if (mapping.group !== 'items' || mapping.split === 'whole') return;
    try {
      const items = makeItems(sources, mapping);
      sources = items.map(i => ({ title: i.title, text: i.steps[0] }));
      settings.mapping.split = 'whole';
      error = '';
    } catch (e) { error = String(e); }
  }

  async function inspect() {
    if (busy || !project || !workflow) return;
    busy = true;
    error = '';
    try {
      const request = stackRequest(project.id, workflow, sources, settings, later ? schedule(start, last, stop) : undefined, externalTaskId);
      const result = await transport.previewLocalRun(request);
      if (result.request.external_task_id !== request.external_task_id)
        throw Error('The daemon did not confirm the external task ID. Check the version and preview again.');
      if (result.request.min_free_bytes !== request.min_free_bytes)
        throw Error('The daemon did not confirm the minimum free space. Check the version and preview again.');
      preview = result;
      await tick();
      content.scrollTop = 0;
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  async function launch() {
    if (busy || !preview || preview.readiness !== null || !project) return;
    busy = true;
    error = '';
    try {
      if (!submitted || !unresolved) submitted = { digest: preview.digest, key: crypto.randomUUID() };
      latest = await transport.startLocalRun(preview, submitted.key);
      submitted = undefined;
      preview = undefined;
      externalTaskId = '';
      sources = [{ title: '', text: '' }];
      board = undefined;
      later = false;
      start = last = stop = '';
      history = true;
      content.scrollTop = 0;
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }
</script>

<button class="local-nav" title="Stacks" aria-label="Stacks" onclick={() => open(true)}>
  <Icon name="layers" size={14}/><span>Stacks</span>
</button>
<button class="local-nav new" title="Stack plans" aria-label="Stack plans" onclick={() => open(false)}>
  <Icon name="plus" size={15}/><span>Stack plans</span>
</button>

<dialog bind:this={dialog} aria-labelledby="local-title" oncancel={e => { if (busy) e.preventDefault(); }}
  onclose={() => opened = false}>
  <header class="run-rule">
    <Icon name={history ? 'activity' : preview ? 'layers' : 'plus'} size={16}/>
    <h2 id="local-title" class="nasa-title text-lg">{history ? 'Stacks' : preview ? 'Preview stack' : 'Stack plans'}</h2>
    <button class="run-control ml-auto" disabled={busy} onclick={() => open(!history)}>
      {history ? preview ? 'Preview stack' : 'Stack plans' : 'Stacks'}
    </button>
    <button class="run-control" aria-label="Close" disabled={busy} onclick={() => dialog.close()}><Icon name="x" size={14}/></button>
  </header>
  <section bind:this={content}>
    {#if history}
      {#if opened}
        <LocalHistory initial={latest} onWorkflow={id => { dialog.close(); onWorkflow(id); }}/>
      {/if}
    {:else if preview}
      {@const r = preview.request}
      <div class="flow">
        <div class="row">
          <strong class="text-base">{project?.name ?? 'Project unavailable'}</strong>
          <span class="run-caption">{modeLabels[r.mode]} · {r.items.length} {r.items.length === 1 ? 'plan' : 'plans'}</span>
        </div>
        {#each preview.permission_notes ?? [] as note}
          <p class="run-panel">{note}</p>
        {/each}
        {#if preview.readiness !== null}<p role="alert">{preview.readiness || 'Update the daemon to check run readiness.'}</p>{/if}
        {#if unresolved && !busy}
          <p role="alert">Start unconfirmed. Check Stacks or retry this exact request. Editing it may create a separate run.</p>
        {/if}
        <div class="chain" class:linked={r.mode === 'linked'}>
          {#each r.items as item, i}
            <div class="node">
              <span class="point">{i + 1}</span>
              <details class="run-panel">
                <summary>
                  {item.title}
                  {#if preview.branches[i]}
                    <span class="row mt-1 text-[var(--text-secondary)]">
                      <Icon name="git-branch" size={13}/><code>{preview.branches[i]}</code>
                      <small>from {i && r.mode === 'linked' ? 'plan ' + i : preview.base?.slice(0,10)}</small>
                    </span>
                  {/if}
                </summary>
                {#each item.steps as step}<pre>{step}</pre>{/each}
              </details>
            </div>
          {/each}
        </div>
        <div class="run-panel run-summary">
          <div class="run-rule"><strong>{preview.workflow_title}</strong><span class="run-caption">Once per plan</span></div>
          <dl>
            <dt>Workflow</dt>
            <dd>
              {preview.step_count} {preview.step_count === 1 ? 'step' : 'steps'} ·
              {preview.check_count} {preview.check_count === 1 ? 'check' : 'checks'} ·
              {preview.gate_count} {preview.gate_count === 1 ? 'decision gate' : 'decision gates'}
            </dd>
            {#each preview.models ?? [] as stage (stage.step_id)}
              <dt>{stage.title}</dt>
              <dd>{stage.provider_id} · <code>{stage.model_id}</code></dd>
            {/each}
            {#if preview.models?.length && r.reasoning_effort}
              <dt>Effort</dt><dd>{r.reasoning_effort}</dd>
            {/if}
            <dt>Timing</dt>
            {#if r.start_at && r.last_start && r.stop_at}
              <dd>Start {dateTime(r.start_at)}<br/>Last plan start {dateTime(r.last_start)}<br/>Hard stop {dateTime(r.stop_at)}</dd>
            {:else}<dd>Now · {r.timeout_minutes} min limit</dd>{/if}
            {#if r.external_task_id}
              <dt>External task ID</dt><dd><code>{r.external_task_id}</code></dd>
            {/if}
            {#if r.min_free_bytes}
              <dt>Minimum free space</dt><dd>{r.min_free_bytes / 1024 ** 2} MiB per volume</dd>
            {/if}
            {#if r.mode !== 'read_only'}
              <dt>Save changes from</dt>
              <dd>{#if r.allowed.length === 1 && r.allowed[0] === '.'}Entire local project{:else}<code>{r.allowed.join(', ')}</code>{/if}</dd>
            {/if}
            {#if preview.commands.length}
              <dt>Commands</dt><dd><code>{preview.commands.join('\n')}</code></dd>
            {/if}
          </dl>
        </div>
        {#if preview.gate_count}<p>Decision gates wait for you in Workflow runs. They can hold up the stack until its time limit.</p>{/if}
        {#if r.mode === 'read_only'}
          <p>{preview.base ? 'The workflow reads a separate Git worktree.' : 'Without a Git base, the workflow reads the project files in place.'}</p>
        {/if}
        <p>Use workflows you trust. Commands and tools run on the daemon host. A separate worktree does not sandbox them.</p>
      </div>
    {:else}
      <fieldset class="flow" disabled={busy}>
        <div class="grid2">
          <label>Project
            <select bind:value={workspace} onchange={() => { choice = ''; board = undefined; }}>
              <option value="">Select a project</option>
              {#each cockpit.workspaces as ws}<option value={ws.id}>{ws.name}</option>{/each}
            </select>
          </label>
          <label>Workflow
            <select bind:value={choice} disabled={!project || loading}>
              <option value="">{loading ? 'Loading…' : 'Choose a workflow'}</option>
              {#each workflows as w}
                <option value={workflowKey(w)} disabled={!!w.trigger_input_step}>
                  {w.title} · {w.scope === 'workspace' ? 'Project' : 'Global'}{w.trigger_input_step ? ' (trigger only)' : ''}
                </option>
              {/each}
            </select>
          </label>
        </div>
        {#if !cockpit.workspaces.length}
          <p>Add a project in the sidebar to start a stack.</p>
        {:else if listError}<p role="alert">{listError}</p>
        {:else if project && !loading && !workflows.length}
          <p>Create a workflow in the editor first.</p>
        {:else if workflow}
          <p>
            {workflow.step_count} {workflow.step_count === 1 ? 'step' : 'steps'} per plan ·
            {#if workflow.gate_count}
              {workflow.gate_count} {workflow.gate_count === 1 ? 'gate waits' : 'gates wait'} for your input.
            {:else}No decision gates.{/if}
          </p>
        {/if}
        <div class="flow compact">
          <strong>Plan order</strong>
          <p>{readOnly ? 'Each plan runs a read-only workflow without creating a branch.' :
            settings.mode === 'linked' ? 'Each plan builds on the previous branch. If one fails, the rest wait.' :
              'Each plan starts from the same commit on a separate branch.'}</p>
        </div>
        <div class="chain" class:linked={settings.mode === 'linked'}>
          {#each sources as source, index (source)}
            <div class="node">
              <span class="point">{index + 1}</span>
              <div class="flow compact">
                <div class="row">
                  <input aria-label={'Title ' + (index+1)} class="grow w-0" maxlength="60" placeholder="Optional title" bind:value={source.title}/>
                  {#if sources.length > 1}
                    <button class="run-control" aria-label={'Move plan ' + (index+1) + ' up'} disabled={!index}
                      onclick={() => sources.splice(index - 1, 2, source, sources[index-1])}>↑</button>
                    <button class="run-control" aria-label={'Move plan ' + (index+1) + ' down'} disabled={index === sources.length-1}
                      onclick={() => sources.splice(index, 2, sources[index+1], source)}>↓</button>
                    <button class="run-control" aria-label={'Remove plan ' + (index+1)} onclick={() => sources.splice(index,1)}>
                      <Icon name="trash" size={13}/>
                    </button>
                  {/if}
                </div>
                <textarea aria-label={'Plan ' + (index+1)} rows={sources.length === 1 ? 4 : 2}
                  placeholder="Describe the work or paste a plan…" bind:value={source.text}></textarea>
              </div>
            </div>
          {/each}
        </div>
        <div class="flow compact">
          <div class="row">
            <button class="run-control" onclick={() => sources.push({title:'',text:''})}><Icon name="plus" size={13}/> Add plan</button>
            <input hidden type="file" multiple accept="text/*,.md,.mdx" bind:this={filePicker} onchange={addFiles}/>
            <button class="run-control" onclick={() => filePicker?.click()}>Import text files</button>
            {#if cockpit.activeWorkspace?.id === workspace}
              <button class="run-control" aria-expanded={!!board} onclick={fromBoard}>From Board</button>
            {/if}
          </div>
          {#if board && boardSession === cockpit.activeSessionId && cockpit.activeWorkspace?.id === workspace}
            <div class="run-panel flow compact">
              <p>Copy text from this session. The original stays on the Board.</p>
              {#each board.cards.filter(c => c.status === 'note') as note}
                <button class="run-control" onclick={() => append([{title:'', text:note.prompt}])}>Note · {note.prompt.slice(0,60)}</button>
              {/each}
              {#each board.tasks ?? [] as task}
                <button class="run-control" onclick={() => append([{title:task.title, text:task.brief}])}>Task · {task.title}</button>
                {#if task.approved}
                  <button class="run-control" onclick={() => addVersion(task.id, task.approved!, task.title)}>Approved v{task.approved} · {task.title}</button>
                {/if}
              {/each}
              {#if !board.tasks?.length && !board.cards.some(c => c.status === 'note')}<p>No tasks or saved notes yet.</p>{/if}
            </div>
          {/if}
        </div>
        <div class="row">
          <label class="inline"><input type="checkbox" bind:checked={later}/> Schedule once</label>
          {#if later}<p>{zone} · Up to 24 hours. Keep the daemon running.</p>{/if}
        </div>
        {#if later}
          <div class="row">
            <label class="grow">Start<input type="datetime-local" bind:value={start}/></label>
            <label class="grow">Last plan start<input type="datetime-local" bind:value={last}/></label>
            <label class="grow">Hard stop<input type="datetime-local" bind:value={stop}/></label>
          </div>
        {/if}
        <details class="run-panel">
          <summary>Advanced · {modeLabels[settings.mode]}{later ? '' : ' · ' + settings.timeout_minutes + ' min'}</summary>
          <div class="flow">
            <label>Personal preset
              <select value={presetName} onchange={e => applyPreset(e.currentTarget.value)}>
                <option value="">Use defaults</option>
                {#each presets as p}<option value={p.name}>{p.name}</option>{/each}
              </select>
            </label>
            <div class="grid2">
              <label>Branch strategy<select bind:value={settings.mode}>
                {#each Object.entries(modeLabels) as [id,label]}<option value={id}>{label}</option>{/each}
              </select></label>
              {#if !readOnly}
                <label>Branch prefix<input maxlength="60" bind:value={settings.branch_prefix}/></label>
              {/if}
            </div>
            {#if !readOnly}
              <div class="flow compact">
                <label class="inline"><input type="checkbox" bind:checked={settings.limitPaths}/> Only save changes from selected paths</label>
                {#if settings.limitPaths}
                  <label>Project-relative files or folders · one per line<textarea rows="2" placeholder="src" bind:value={settings.paths}></textarea></label>
                {/if}
              </div>
            {/if}
            <div class="row">
              <label class="grow">Interpret each plan
                <select bind:value={mapping.split}>
                  <option value="whole">Keep together</option><option value="heading">Split by heading</option>
                  <option value="checkbox">Unchecked boxes</option><option value="separator">Custom separator</option>
                </select>
              </label>
              {#if mapping.split === 'heading'}
                <label>Level<select bind:value={mapping.level}>{#each [1,2,3,4,5,6] as level}<option value={level}>{'#'.repeat(level)}</option>{/each}</select></label>
              {:else if mapping.split === 'separator'}
                <label>Separator line<input bind:value={mapping.separator} maxlength="64"/></label>
              {/if}
              {#if mapping.split !== 'whole'}
                <label>Make each section<select bind:value={mapping.group}><option value="items">A separate plan</option><option value="steps">Part of one plan</option></select></label>
                {#if mapping.group === 'items'}<button class="run-control self-end" onclick={materialize}>Split and edit</button>{/if}
              {/if}
            </div>
            {#if mapping.split === 'heading' || mapping.split === 'checkbox'}<p>Introductory text goes with every section. Check the split in Preview.</p>{/if}
            <div class="row">
              <label class="grow">Base provider
                <select bind:value={settings.provider_id} onchange={() => settings.model_id = ''}>
                  <option value="">Use default</option>
                  {#if settings.provider_id && !provider}<option disabled value={settings.provider_id}>Unavailable provider</option>{/if}
                  {#each providers as p}<option value={p.id}>{p.name}</option>{/each}
                </select>
              </label>
              <label class="grow">Base model<input list="local-models" bind:value={settings.model_id} placeholder="Use default"/></label>
              <datalist id="local-models">{#each models as model}<option value={model}></option>{/each}</datalist>
              <label class="grow">Effort<select bind:value={settings.reasoning_effort}>
                <option value="">Use default</option>
                {#each efforts as level}<option>{level}</option>{/each}
              </select></label>
            </div>
            <p>Each stage keeps its workflow model. Base settings fill in missing choices.</p>
            <div class="grid2">
              {#if !later}
                <label>Time limit (minutes)<input type="number" min="1" max="1440" bind:value={settings.timeout_minutes}/></label>
              {/if}
              <label>Minimum free space (MiB)
                <input type="text" inputmode="numeric" placeholder="Off" bind:value={settings.minFreeMiB} aria-describedby="local-space-help"/>
              </label>
            </div>
            <p id="local-space-help">Check each volume before starting a plan. Leave blank or enter 0 to skip this check.</p>
            <label>External task ID (optional)
              <input type="text" placeholder="ENG-42" autocomplete="off" bind:value={externalTaskId}/>
            </label>
            <details class="run-panel" ontoggle={() => saved = ''}>
              <summary>Save as personal preset</summary>
              <div class="flow">
                <p>Remember these settings on this device. Plans, workflow, project and schedule stay out.</p>
                <div class="row">
                  <input class="grow" oninput={() => saved = ''} aria-label="Preset name" placeholder="Preset name" maxlength="64" bind:value={presetName}/>
                  <button class="run-control" disabled={!presetName.trim()} onclick={() => updatePresets(false)}>{exists ? 'Update preset' : 'Save preset'}</button>
                  {#if exists}<button class="run-control danger" onclick={() => updatePresets(true)}>Delete</button>{/if}
                </div>
                {#if saved}<p role="status">{saved}</p>{/if}
              </div>
            </details>
          </div>
        </details>
      </fieldset>
    {/if}
  </section>
  {#if !history}
    {#if error}<p role="alert" class="px-4 pt-2">{error}</p>{/if}
    <footer class="run-rule">
      <span class="run-caption">{readOnly ? 'Read-only' : 'Local branches'}</span>
      {#if preview}
        <button class="run-control ml-auto" disabled={busy} onclick={() => { preview = undefined; error = ''; }}>Edit</button>
        <button class="run-control primary" disabled={busy || preview.readiness !== null || !project} onclick={launch}>
          {busy ? 'Submitting…' : unresolved ? 'Retry same request' : preview.request.start_at ? 'Schedule once' : 'Run now'}
        </button>
      {:else}
        <button class="run-control ml-auto" disabled={busy} onclick={() => dialog.close()}>Cancel</button>
        <button class="run-control primary" disabled={!!cockpit.policyProblem || busy || !project || !workflow} onclick={inspect}>{busy ? 'Working…' : 'Preview stack'}</button>
      {/if}
    </footer>
  {/if}
</dialog>

<style>
  .local-nav {display:flex; align-items:center; gap:6px; padding:0 12px; border-left:1px solid var(--line); font-size:12px; white-space:nowrap; color:var(--text-secondary)}
  .local-nav.new {color:var(--text-primary); background:var(--accent-paper-soft)}
  .local-nav:hover {background:var(--bg-hover); color:var(--text-primary)}
  @container (max-width: 620px) { .local-nav {padding:0 9px} .local-nav:not(.new) span {display:none} }
  @container (max-width: 430px) { .local-nav.new span {display:none} }
  dialog {margin:auto; width:min(680px,96vw); max-height:92dvh; border:1px solid var(--border-interactive); background:var(--bg-surface); color:var(--text-primary); font-size:13px; overflow-wrap:anywhere}
  dialog[open] {display:flex; flex-direction:column}
  dialog::backdrop {background:rgba(0,0,0,.55)}
  header.run-rule {padding:10px 16px; gap:10px}
  header,footer {flex-shrink:0; background:var(--bg-elevated)}
  section {padding:16px; overflow:auto; overscroll-behavior:contain}
  .flow {display:grid; grid-template-columns:minmax(0,1fr); gap:14px; min-width:0}
  .flow.compact {gap:6px}
  .row {display:flex; flex-wrap:wrap; align-items:center; gap:8px}
  .grid2 {display:grid; grid-template-columns:repeat(auto-fit,minmax(min(230px,100%),1fr)); gap:10px}
  label {display:grid; gap:4px; font-weight:500; min-width:0}
  label.inline {display:flex; gap:6px}
  :is(input:not([type=checkbox]),select,textarea) {padding:7px 9px; min-width:0; background:var(--bg-input); border:1px solid var(--border-strong); color:var(--text-primary); border-radius:var(--radius-ctrl); font-weight:400}
  textarea {resize:vertical; line-height:1.5}
  :is(input:not([type=checkbox]),select,textarea):focus-visible {outline:1px solid var(--border-focus)}
  p {font-size:12px; color:var(--text-secondary)}
  [role=alert] {color:var(--accent-amber-badge); max-height:20vh; overflow:auto}
  summary {padding:9px 12px; font-weight:500}
  .run-summary {background:var(--bg-input)}
  .run-summary .run-rule {background:var(--bg-elevated)}
  dl {display:grid; grid-template-columns:1fr 3fr; gap:7px 12px; padding:12px}
  dt {color:var(--text-secondary)}
  .flow.run-panel,details > .flow {padding:12px; gap:8px; background:var(--bg-input)}
  code,pre {font:12px/1.6 var(--font-mono); white-space:pre-wrap; overflow-wrap:anywhere; color:var(--text-secondary)}
  pre {padding:10px; background:var(--bg-code); border-top:1px solid var(--line)}
  footer.run-rule {border-top:1px solid var(--border-strong); border-bottom:none; padding:12px 16px}
  .chain {display:grid; gap:12px; grid-template-columns:minmax(0,1fr)}
  .node {display:grid; position:relative; gap:10px; grid-template-columns:26px minmax(0,1fr)}
  .point {margin-top:4px; height:26px; display:grid; place-items:center; border:1px solid var(--border-interactive); border-radius:50%; background:var(--accent-paper-soft); font:12px var(--font-mono)}
  .linked .node:not(:last-child)::before {content:''; position:absolute; top:30px; bottom:-16px; left:12px; width:1px; background:var(--border-interactive)}
  small {font-size:12px}
</style>
