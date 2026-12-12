<script lang="ts">
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport, type Wiki, type WikiPage } from '$lib/transport/client';
  import { renderMarkdown } from '$lib/utils/markdown';
  let { session }: {session:string} = $props();
  let wiki = $state<Wiki>();
  let search = $state('');
  let editing = $state(false);
  let preview = $state(false);
  let selected = $state<WikiPage>();
  let title = $state('');
  let body = $state('');
  let project = $state(false);
  let pinned = $state(false);
  let busy = $state(false);
  let error = $state('');
  let confirmDelete = $state(false);
  let pages = $derived(wiki?.pages.filter(p => (p.title + ' ' + p.body).toLowerCase().includes(search.toLowerCase())) ?? []);
  let links = $derived(wiki?.pages.filter(p => p.id !== selected?.id &&
    (body.includes('[[' + p.title + ']]') || (title && p.body.includes('[[' + title + ']]')))) ?? []);

  async function change(edit?:object) {
    busy = true;
    error = '';
    try {
      wiki = await transport.wiki(session,edit);
      return true;
    } catch(e) { error = String(e); return false; }
    finally { busy = false; }
  }
  function open(page?: WikiPage) {
    selected = page;
    title = page?.title ?? '';
    body = page?.body ?? '';
    project = page?.project ?? !!wiki?.workspace_id;
    pinned = page?.pinned ?? false;
    preview = !!page;
    confirmDelete = false;
    editing = true;
  }
  async function save() {
    if (await change({action:'save', id:selected?.id, revision:selected?.revision, title, body, pinned,
      workspace_id:project ? wiki?.workspace_id : null})) {
      editing = false;
      search = '';
    }
  }
  onMount(async () => {
    if (cockpit.isDesktop) await change();
  });
  $effect(() => {
    const draft = cockpit.wikiDraft;
    if (wiki && draft?.session === session) {
      open();
      title = draft.title;
      body = draft.body;
      cockpit.wikiDraft = null;
    }
  });
</script>

<section class="mb-4 space-y-3 text-xs">
  <div class="flex items-center justify-between">
    <h2 class="font-semibold">Shared wiki</h2>
    {#if wiki && !editing}<button class="action" onclick={() => open()}>+ New page</button>{/if}
  </div>
  {#if !cockpit.isDesktop}
    <p>Connect to the desktop daemon to use shared memory.</p>
  {:else if wiki}
    {#if editing}
      <div class="flex justify-between">
        <button onclick={() => editing = false}>← Pages</button>
        <button class="action" onclick={() => preview = !preview}>{preview ? 'Edit' : 'Preview'}</button>
      </div>
      {#if preview}
        <h3 class="text-sm font-semibold break-words">{title}</h3>
        <div class="md-prose break-words">{@html renderMarkdown(body)}</div>
        {#if links.length}
          <p class="muted">Links and backlinks</p>
          {#each links as p}<button class="action" onclick={() => open(p)}>{p.title}</button>{/each}
        {/if}
      {:else}
        <input placeholder="Page title" aria-label="Page title" bind:value={title} />
        <select aria-label="Memory scope" bind:value={project} disabled={!!selected}>
          <option value={false}>Harness · all chats</option>
          {#if wiki.workspace_id}<option value={true}>Project · {cockpit.activeWorkspace?.name}</option>{/if}
        </select>
        <textarea rows="10" aria-label="Page content" placeholder="Markdown notes. Link with [[Page title]]." bind:value={body}></textarea>
        <label><input type="checkbox" bind:checked={pinned} /> Pin for recall</label>
        <p class="muted">Saved excerpts can reach selected models. Keep secrets out. Only save information you want shared.</p>
        <div class="flex items-center justify-between">
          <button disabled={busy || !title.trim() || !body.trim()} class="action" onclick={save}>Save page</button>
          {#if selected}
            <button disabled={busy} class="text-[var(--accent-red)]" onclick={async () => {
              if (!confirmDelete) {confirmDelete = true; return;}
              if (await change({action:'delete',id:selected?.id,revision:selected?.revision})) editing = false;
            }}>{confirmDelete ? 'Confirm delete' : 'Delete'}</button>
          {/if}
        </div>
      {/if}
    {:else}
      <label><input type="checkbox" checked={wiki.enabled} disabled={busy}
        onchange={e => change({action:'settings',enabled:e.currentTarget.checked,advisers:wiki?.advisers})}/> Recall in this chat</label>
      <label><input type="checkbox" checked={wiki.advisers && wiki.enabled} disabled={busy || !wiki.enabled}
        onchange={e => change({action:'settings',enabled:true,advisers:e.currentTarget.checked})}/> Share recall with advisers</label>
      <p class="muted">Pinned and matching excerpts accompany new turns. Use [[Page title]] for priority. Earlier messages retain their context.</p>
      <input aria-label="Search memory" type="search" placeholder="Search wiki" bind:value={search} />
      {#each pages as p (p.id)}
        <button class="page" onclick={() => open(p)}>
          <span class="muted">{p.project ? 'Project' : 'Harness'} {p.pinned ? '· Pinned' : ''} · v{p.revision}</span>
          <strong class="block truncate">{p.title}</strong>
          <span class="muted block truncate">{p.body}</span>
        </button>
      {:else}
        <p class="muted">{search ? 'No matching pages.' : 'Save preferences here. Attach a project for project-only notes.'}</p>
      {/each}
    {/if}
  {/if}
  {#if error}
    <p role="alert" class="text-[var(--accent-red)]">{error}</p>
    <button onclick={async () => {if(await change()) editing = false;}}>Reload pages</button>
  {/if}
</section>

<style>
  input:not([type=checkbox]), textarea, select, .page {
    display:block; width:100%; text-align:left; padding:.65rem; background:var(--bg-surface);
    border:1px solid var(--border-strong); border-radius:.6rem; color:var(--text-primary)
  }
  label {display:flex;gap:.5rem;align-items:center}
  .action {color:var(--accent-blue); padding:.3rem .5rem; border-radius:.4rem; background:var(--accent-blue-soft)}
  .muted {color:var(--text-secondary);font-size:.7rem;line-height:1.6}
  .page:hover {border-color:var(--accent-blue)}
  button:disabled {opacity:.5}
</style>
