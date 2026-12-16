<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type Board } from '$lib/transport/client';
  import type { LocalRun, LocalRunPreview, LocalRunRequest, RunAgent } from '$lib/types/localRuns';
  import Icon from '../Icon.svelte';
  import LocalHistory from './LocalHistory.svelte';
  import {
    dateTime, defaults, editScope, efforts, makeItems, modeLabels, preset, presetKey, schedule,
    type Preset, type Source
  } from './localRuns';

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
  let commands = $state('');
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
  const provider = $derived(cockpit.providers.find(p => p.id === 'codex'));
  const models = $derived([...new Set([...(provider?.model_catalog ?? []),
    ...(provider?.models ?? []).map(m => m.model_id)])].filter(m => m && m !== 'default'));
  function baseSettings() {
    const session = cockpit.activeSession;
    const model = session?.active_provider === 'codex' && models.includes(session.active_model)
      ? session.active_model : models[0] ?? '';
    return defaults(model, provider?.default_effort ?? 'medium');
  }
  let settings = $state(defaults('', 'medium'));
  const readOnly = $derived(settings.mode === 'read_only');
  const mapping = $derived(settings.mapping);
  const project = $derived(cockpit.workspaces.find(w => w.id === workspace));
  const lines = (text: string) => text.split('\n').map(s => s.trim()).filter(Boolean);
  let expanded = $state(false);
  let saved = $state('');
  // An acknowledgement may be lost after dispatch. Retries always carry the original key.
  let submitted = $state<{ digest: string; key: string }>();
  let unresolved = $derived(submitted && submitted.digest === preview?.digest);

  onMount(() => {
    zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    settings = baseSettings();
    try {
      const stored = JSON.parse(localStorage.getItem(presetKey) ?? '[]') as Preset[];
      presets = stored.map(p => preset(p.name, p.settings));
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
    settings = selected ? preset(name, selected.settings).settings : baseSettings();
    presetName = name;
    commands = '';
    expanded = !!selected;
    error = '';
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
    if (busy || !project) return;
    busy = true;
    error = '';
    try {
      const request: LocalRunRequest = {
        workspace_id: project.id, items: makeItems(sources, mapping), mode: settings.mode,
        branch_prefix: readOnly ? 'local' : settings.branch_prefix,
        allowed: editScope(settings), checks: readOnly ? [] : lines(commands),
        writer: readOnly ? settings.reviewer : settings.writer, reviewer: settings.reviewer,
        repairs: readOnly ? 0 : settings.repairs, max_sessions: settings.max_sessions,
        timeout_minutes: settings.timeout_minutes, ...(later ? schedule(start, last, stop) : {})
      };
      if (request.start_at && request.stop_at && request.stop_at - request.start_at > request.timeout_minutes * 60) {
        expanded = true;
        throw Error('Increase the time limit to cover the scheduled window or choose an earlier hard stop.');
      }
      if (!Number.isInteger(request.timeout_minutes) || !Number.isInteger(request.max_sessions)) {
        expanded = true;
        throw Error('Set whole numbers for the time and session limits.');
      }
      preview = await transport.previewLocalRun(request);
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
      sources = [{ title: '', text: '' }];
      commands = '';
      board = undefined;
      later = false;
      start = last = stop = '';
      history = true;
      content.scrollTop = 0;
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }
</script>

<button class="local-nav" title="Local runs" aria-label="Local runs" onclick={() => open(true)}>
  <Icon name="layers" size={14}/><span>Local runs</span>
</button>
<button class="local-nav new" title="New run" aria-label="New run" onclick={() => open(false)}>
  <Icon name="plus" size={15}/><span>New run</span>
</button>

<dialog bind:this={dialog} aria-labelledby="local-title" oncancel={e => { if (busy) e.preventDefault(); }}
  onclose={() => opened = false}>
  <header class="run-rule">
    <Icon name={history ? 'activity' : preview ? 'layers' : 'plus'} size={16}/>
    <h2 id="local-title" class="nasa-title text-lg">{history ? 'Local runs' : preview ? 'Review run' : 'New run'}</h2>
    <button class="run-control ml-auto" disabled={busy} onclick={() => open(!history)}>
      {history ? preview ? 'Review run' : 'New run' : 'Local runs'}
    </button>
    <button class="run-control" aria-label="Close" disabled={busy} onclick={() => dialog.close()}><Icon name="x" size={14}/></button>
  </header>
  <section bind:this={content}>
    {#if history}
      {#if opened}<LocalHistory initial={latest}/>{/if}
    {:else if preview}
      {@const r = preview.request}
      <div class="flow">
        <div class="row">
          <strong class="text-base">{project?.name ?? 'Project unavailable'}</strong>
          <span class="run-caption">{modeLabels[r.mode]} · {r.items.length} {r.items.length === 1 ? 'item' : 'items'}</span>
        </div>
        {#if preview.readiness !== null}<p role="alert">{preview.readiness || 'Update the daemon to check run readiness.'}</p>{/if}
        {#if unresolved && !busy}
          <p role="alert">Start unconfirmed. Check Local runs or retry this exact request. Editing it may create a separate run.</p>
        {/if}
        <div class="run-panel run-summary">
          <div class="run-rule">
            <strong>Up to {preview.max_sessions} Codex {preview.max_sessions === 1 ? 'session' : 'sessions'}</strong>
            <span class="run-caption">{r.timeout_minutes} min limit</span>
          </div>
          <dl>
            <dt>Timing</dt>
            {#if r.start_at && r.last_start && r.stop_at}
              <dd>Starts {dateTime(r.start_at)}<br/>Last item start {dateTime(r.last_start)}<br/>Hard stop {dateTime(r.stop_at)}</dd>
            {:else}<dd>Run now</dd>{/if}
            {#if r.mode !== 'read_only'}<dt>Writer</dt><dd>{r.writer.model} · {r.writer.effort} effort</dd>{/if}
            <dt>Reviewer</dt><dd>{r.reviewer.model} · {r.reviewer.effort} effort</dd>
            {#if preview.base}
              <dt>Base commit</dt><dd><code title={preview.base}>{preview.base.slice(0,12)}</code> · Committed files only</dd>
            {:else}
              <dt>Input</dt><dd>Task text only. No files from this project will be included.</dd>
            {/if}
            {#if r.mode !== 'read_only'}
              <dt>Repairs</dt><dd>{r.repairs ? 'One per item' : 'None'}</dd>
              <dt>Allowed edits</dt>
              <dd>{#if r.allowed.length === 1 && r.allowed[0] === '.'}Entire local project{:else}<code>{r.allowed.join(', ')}</code>{/if}</dd>
              <dt>Checks</dt><dd><code>{r.checks.join('\n')}</code></dd>
            {/if}
          </dl>
        </div>
        {#each r.items as item, i}
          <details class="run-panel" open={r.items.length === 1}>
            <summary>{i + 1}. {item.title} · {item.steps.length} {item.steps.length === 1 ? 'step' : 'steps'}
              {#if preview.branches[i]}
                <span class="row mt-1 text-[var(--text-secondary)]"><Icon name="git-branch" size={13}/><code>{preview.branches[i]}</code></span>
              {/if}
            </summary>
            {#each item.steps as step}<pre>{step}</pre>{/each}
          </details>
        {/each}
        <p>No push, PR or deployment. Codex may process task text and code. Startup checks run before work begins.</p>
      </div>
    {:else}
      <fieldset class="flow" disabled={busy}>
        <div class="grid2">
          <label>Project
            <select bind:value={workspace} onchange={() => { commands = ''; board = undefined; }}>
              <option value="">Select a project</option>
              {#each cockpit.workspaces as ws}<option value={ws.id}>{ws.name}</option>{/each}
            </select>
          </label>
          <label>Personal preset
            <select value={presetName} onchange={e => applyPreset(e.currentTarget.value)}>
              <option value="">Use defaults</option>
              {#each presets as p}<option value={p.name}>{p.name}</option>{/each}
            </select>
          </label>
        </div>
        {#if !cockpit.workspaces.length}<p>Add a project in the sidebar to start a local run.</p>{/if}
        <div class="flow">
          {#each sources as source, index (source)}
            <div class="flow compact">
              <div class="row">
                <span class="run-caption">Input {index + 1}</span>
                <input aria-label={'Title ' + (index+1)} class="grow w-0" maxlength="60" placeholder="Optional title" bind:value={source.title}/>
                {#if index}
                  <button class="run-control" aria-label={'Move input ' + (index+1) + ' up'}
                    onclick={() => sources.splice(index - 1, 2, source, sources[index-1])}>↑</button>
                  <button class="run-control" title="Merge with previous input" onclick={() => {
                    sources[index-1].text += '\n\n' + source.text;
                    sources.splice(index, 1);
                  }}>Merge up</button>
                {/if}
                {#if sources.length > 1}
                  <button class="run-control" aria-label={'Remove input ' + (index+1)} onclick={() => sources.splice(index,1)}>
                    <Icon name="trash" size={13}/>
                  </button>
                {/if}
              </div>
              <textarea aria-label={'Task ' + (index+1)} rows={sources.length === 1 ? 5 : 2}
                placeholder="Describe a task or paste a checklist…" bind:value={source.text}></textarea>
            </div>
          {/each}
          <div class="row">
            <button class="run-control" onclick={() => sources.push({title:'',text:''})}><Icon name="plus" size={13}/> Add input</button>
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
          <div class="row">
            <label class="grow">Interpret each input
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
              <label>Make each section<select bind:value={mapping.group}><option value="items">A separate item</option><option value="steps">A step in one item</option></select></label>
              {#if mapping.group === 'items'}<button class="run-control self-end" onclick={materialize}>Split and edit</button>{/if}
            {/if}
          </div>
          {#if mapping.split === 'heading' || mapping.split === 'checkbox'}<p>Introductory text goes with every section. Check the split in Preview.</p>{/if}
        </div>
        <div>
          <label>Workflow<select bind:value={settings.mode}>
            {#each Object.entries(modeLabels) as [id,label]}<option value={id}>{label}</option>{/each}
          </select></label>
          <p class="mt-1">{readOnly ? 'One Codex report per item. No branch or edits.' :
            settings.mode === 'linked' ? 'Each branch starts at the previous verified result. A blocked item holds the rest.' :
              'Separate branches from the same base. Other items can continue after a failed check or review.'}</p>
        </div>
        {#if !readOnly}
          <div class="flow compact">
            <label class="inline"><input type="checkbox" bind:checked={settings.limitPaths}/> Limit edits to selected paths</label>
            {#if settings.limitPaths}
              <label>Project-relative files or folders · one per line<textarea rows="2" placeholder="src" bind:value={settings.paths}></textarea></label>
            {:else}
              <p>Edits may span the entire isolated project. Your original checkout stays untouched.</p>
            {/if}
          </div>
          <div class="flow compact">
            <label>Trusted checks · one per line<textarea rows="2" placeholder="npm test" bind:value={commands}></textarea></label>
            <p>Each line runs offline in a fresh copy of committed files without installed dependencies or caches. Join dependent steps with <code>&amp;&amp;</code>. Presets never store commands.</p>
          </div>
        {/if}
        <details class="run-panel" bind:open={expanded}>
          <summary>Models and limits · Codex · {settings.max_sessions} sessions · {settings.timeout_minutes} min</summary>
          <div class="flow">
            {#snippet agent(role: string, choice: RunAgent)}
              <div class="row">
                <label class="grow">{role} model<input list="local-models" bind:value={choice.model}/></label>
                <label>{role} effort<select bind:value={choice.effort}>{#each efforts as level}<option>{level}</option>{/each}</select></label>
              </div>
            {/snippet}
            <datalist id="local-models">{#each models as model}<option value={model}></option>{/each}</datalist>
            {#if !readOnly}{@render agent('Writer', settings.writer)}{/if}
            {@render agent('Reviewer', settings.reviewer)}
            <div class="grid2">
              <label>Session limit<input type="number" min="1" max="200" bind:value={settings.max_sessions}/></label>
              <label>Time limit (minutes)<input type="number" min="1" max="1440" bind:value={settings.timeout_minutes}/></label>
              {#if !readOnly}
                <label>Branch prefix<input maxlength="60" bind:value={settings.branch_prefix}/></label>
                <label>Repairs per item<select bind:value={settings.repairs}><option value={0}>None</option><option value={1}>One</option></select></label>
              {/if}
            </div>
          </div>
        </details>
        <div class="row">
          <label class="inline"><input type="checkbox" bind:checked={later}/> Schedule once</label>
          {#if later}<p>{zone} · The minute limit starts at the scheduled time. Keep the daemon running.</p>{/if}
        </div>
        {#if later}
          <div class="row">
            <label class="grow">Start<input type="datetime-local" bind:value={start}/></label>
            <label class="grow">Last item start<input type="datetime-local" bind:value={last}/></label>
            <label class="grow">Hard stop<input type="datetime-local" bind:value={stop}/></label>
          </div>
        {/if}
        <details class="run-panel" ontoggle={() => saved = ''}>
          <summary>Save as personal preset</summary>
          <div class="flow">
            <p>Remember these settings on this device. Inputs, commands, project and schedule stay out.</p>
            <div class="row">
              <input class="grow" oninput={() => saved = ''} aria-label="Preset name" placeholder="Preset name" maxlength="64" bind:value={presetName}/>
              <button class="run-control" disabled={!presetName.trim()} onclick={() => updatePresets(false)}>{exists ? 'Update preset' : 'Save preset'}</button>
              {#if exists}<button class="run-control danger" onclick={() => updatePresets(true)}>Delete</button>{/if}
            </div>
            {#if saved}<p role="status">{saved}</p>{/if}
          </div>
        </details>
      </fieldset>
    {/if}
  </section>
  {#if !history}
    {#if error}<p role="alert" class="px-4 pt-2">{error}</p>{/if}
    <footer class="run-rule">
      <span class="run-caption">Local only · Codex</span>
      {#if preview}
        <button class="run-control ml-auto" disabled={busy} onclick={() => { preview = undefined; error = ''; }}>Edit</button>
        <button class="run-control primary" disabled={busy || preview.readiness !== null || !project} onclick={launch}>
          {busy ? 'Submitting…' : unresolved ? 'Retry same request' : preview.request.start_at ? 'Schedule once' : 'Run now'}
        </button>
      {:else}
        <button class="run-control ml-auto" disabled={busy} onclick={() => dialog.close()}>Cancel</button>
        <button class="run-control primary" disabled={busy || !project} onclick={inspect}>{busy ? 'Working…' : 'Preview run'}</button>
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
</style>
