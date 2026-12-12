<script lang="ts">
  import SwarmStatus from './SwarmStatus.svelte';
  import ContextPreview from './ContextPreview.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { AttachmentItem } from '$lib/types/cockpit';
  import { formatCacheRate, formatTokens } from '$lib/utils/format';
  import Icon from './Icon.svelte';
  import ModelSelector from './ModelSelector.svelte';
  import Consult from './Consult.svelte';
  import {transport, type BoardRole} from '$lib/transport/client';
  import WorkflowLauncher from './WorkflowLauncher.svelte';

  let {
    draft = $bindable('')
  }: {
    draft?: string;
  } = $props();

  let textareaEl = $state<HTMLTextAreaElement | null>(null);
  let fileInputEl = $state<HTMLInputElement | null>(null);
  let attachments = $state<AttachmentItem[]>([]);
  let isDragging = $state(false);
  let mentionIndex = $state(0);

  let isStreaming = $derived(cockpit.activeSession.status === 'streaming');
  let blockingWorkflow = $derived(
    cockpit.getSessionBlockingWorkflowRun(cockpit.activeSession.id)
  );
  let stats = $derived(cockpit.activeSessionStats);
  let activeBinding = $derived(cockpit.activeBinding);

  let mentionMatch = $derived.by(() => {
    if (cockpit.activeSession.mode !== 'work' || !cockpit.activeWorkspace) return null;
    const match = draft.match(/(?:^|\s)@([^\s@]*)$/);
    return match ? match[1] : null;
  });

  let mentionCandidates = $derived.by(() => {
    if (mentionMatch === null || !cockpit.activeWorkspace) return [];
    const q = mentionMatch.toLowerCase();
    return cockpit.activeWorkspace.sample_files
      .filter((f) => f.toLowerCase().includes(q))
      .slice(0, 6);
  });

  let unsupportedAttachmentWarning = $derived.by(() => {
    if (attachments.length === 0) return null;
    const hasImage = attachments.some((a) => a.kind === 'image');
    if (hasImage && cockpit.activeModel.supports_attachments === false) {
      return `${cockpit.activeModel.display_name}: image attachments unsupported`;
    }
    return null;
  });

  $effect(() => {
    void draft;
    if (!textareaEl) return;
    textareaEl.style.height = 'auto';
    textareaEl.style.height = `${Math.min(textareaEl.scrollHeight, 220)}px`;
  });

  function pickMention(filePath: string) {
    draft = draft.replace(/(?:^|\s)@[^\s@]*$/, (m) => (m.startsWith(' ') ? ' ' : ''));
    if (!attachments.some((a) => a.path === filePath)) {
      const name = filePath.split('/').pop() ?? filePath;
      attachments = [
        ...attachments,
        {
          id: `att-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`,
          name,
          path: filePath,
          kind: 'workspace_file'
        }
      ];
    }
    textareaEl?.focus();
  }

  function addFiles(files: FileList | null) {
    if (!files) return;
    const added: AttachmentItem[] = [];
    for (const file of Array.from(files)) {
      const isImage = file.type.startsWith('image/');
      added.push({
        id: `att-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`,
        name: file.name,
        path: file.name,
        kind: isImage ? 'image' : 'file',
        media_type: file.type || undefined,
        size_bytes: file.size
      });
    }
    attachments = [...attachments, ...added];
  }

  function removeAttachment(id: string) {
    attachments = attachments.filter((a) => a.id !== id);
  }

  let swarm = $derived(/^\s*\/swarm(?:\s|$)/.test(draft));
  let roles = $state<BoardRole[]>([]);
  let rosterStatus = $state<'loading' | 'ready' | 'failed'>('loading');
  $effect(() => {
    if (!swarm) return;
    const id = cockpit.activeSession.id;
    void cockpit.boardRevision;
    let active = true;
    roles = [];
    rosterStatus = 'loading';
    void transport.board(id).then(b => {
      if (active) { roles = b.roles; rosterStatus = 'ready'; }
    }).catch(() => { if (active) rosterStatus = 'failed'; });
    return () => { active = false; };
  });

  function submit() {
    if (/^\/swarm\s+board$/.test(draft.trim())) {
      cockpit.boardRequest = cockpit.activeSession.id;
      draft = '';
      return;
    }
    if (isStreaming || blockingWorkflow || unsupportedAttachmentWarning) return;
    if (!draft.trim() && attachments.length === 0) return;
    const { active_provider, active_model } = cockpit.activeSession;
    if (!cockpit.getProvider(active_provider)?.enabled || !cockpit.getModel(active_provider, active_model)) {
      cockpit.pushToast('Choose an available model before sending.', 'warning');
      cockpit.modelPickerOpen = true;
      return;
    }
    if (swarm && !draft.trim().slice(6).trim()) {
      cockpit.pushToast('Describe the task after /swarm, or type /swarm board.', 'warning');
      return;
    }
    const text = draft;
    const id = cockpit.activeSession.id;
    const attached = [...attachments];
    draft = '';
    attachments = [];
    void cockpit.sendUserMessage(text, attached).then(sent => {
      if (!sent && !draft && !attachments.length && cockpit.activeSession.id === id) {
        draft = text;
        attachments = attached;
      }
    });
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Tab' && !e.shiftKey && /^\/s(?:w(?:a(?:r(?:m)?)?)?)?$/.test(draft)) {
      e.preventDefault();
      draft = '/swarm ';
      return;
    }
    if (mentionCandidates.length > 0) {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        mentionIndex = (mentionIndex + 1) % mentionCandidates.length;
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        mentionIndex = (mentionIndex - 1 + mentionCandidates.length) % mentionCandidates.length;
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        pickMention(mentionCandidates[mentionIndex] ?? mentionCandidates[0]);
        return;
      }
    }

    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      submit();
    }
  }

  function handleDrop(e: DragEvent) {
    e.preventDefault();
    isDragging = false;
    addFiles(e.dataTransfer?.files ?? null);
  }
</script>

<footer
  class="shrink-0 border-t border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-4 pt-3 pb-2.5 sm:px-7"
>
  <div class="relative mx-auto w-full max-w-[780px]">
    {#if mentionCandidates.length > 0}
      <div
        class="absolute bottom-full left-0 z-20 mb-2 w-full max-w-md overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-1"
        style="box-shadow: var(--shadow-popover);"
      >
        {#each mentionCandidates as file, idx (file)}
          <button
            type="button"
            class="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition {idx ===
            mentionIndex
              ? 'bg-[var(--bg-active)] text-[var(--text-primary)]'
              : 'text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
            onclick={() => pickMention(file)}
          >
            <Icon name="file-code" size={13} class="text-[var(--accent-blue)]" />
            <span class="font-mono-code truncate">{file}</span>
          </button>
        {/each}
      </div>
    {/if}

    {#if unsupportedAttachmentWarning}
      <div
        class="mb-2 flex items-center gap-2 rounded-lg border border-[var(--accent-amber)]/40 bg-[var(--accent-amber-soft)] px-3 py-1.5 text-xs text-[var(--accent-amber)]"
      >
        <Icon name="alert" size={13} />
        <span>{unsupportedAttachmentWarning}</span>
      </div>
    {/if}

    <SwarmStatus />
    {#if swarm}
      <div class="mb-2 rounded-xl border border-[var(--accent-blue)]/40 bg-[var(--accent-blue-soft)] px-3 py-2 text-xs">
        <div class="flex items-center justify-between gap-2">
          <strong>Swarm · {cockpit.activeModel.display_name} leads</strong>
          <button class="text-[var(--accent-blue)]" onclick={() => cockpit.boardRequest = cockpit.activeSession.id}>Manage roles</button>
        </div>
        <p class="my-1 text-[var(--text-secondary)]">
          The driver selects 2–16 independent workers and up to 8 verifiers. Each uses quota. Workers share briefs and enabled memory.
          {cockpit.activeSession.mode === 'work' ? 'Use /swarm --read-only for inspection. Editing requires a clean Git root. Review each worker branch before merging.' : 'Chat only. No project files.'}
        </p>
        <div class="flex flex-wrap gap-1">
          <span class="rounded-md bg-[var(--bg-surface)] px-2 py-1">Default · {cockpit.activeModel.display_name}</span>
          {#if rosterStatus !== 'ready'}<span>{rosterStatus === 'loading' ? 'Loading…' : 'Board unavailable'}</span>{/if}
          {#each roles as r}
            <span title={r.instructions} class="rounded-md bg-[var(--bg-surface)] px-2 py-1">{r.name} · {r.model}</span>
          {/each}
        </div>
      </div>
    {/if}

    <!-- Composer surface -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="relative rounded-2xl border transition {isDragging
        ? 'border-[var(--accent-blue)] bg-[var(--accent-blue-soft)]'
        : 'border-[var(--border-strong)] bg-[var(--bg-surface)] focus-within:border-[var(--border-focus)]'}"
      ondragover={(e) => {
        e.preventDefault();
        isDragging = true;
      }}
      ondragleave={() => (isDragging = false)}
      ondrop={handleDrop}
    >
      {#if isDragging}
        <div
          class="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-2xl bg-[var(--bg-elevated)]/90 text-xs font-medium text-[var(--accent-blue)]"
        >
          Drop to attach
        </div>
      {/if}

      {#if attachments.length > 0}
        <div class="flex flex-wrap gap-1.5 px-3.5 pt-2.5">
          {#each attachments as att (att.id)}
            <span
              class="inline-flex items-center gap-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[0.72rem] text-[var(--text-primary)]"
            >
              <Icon
                name={att.kind === 'image' ? 'image' : 'file-code'}
                size={12}
                class="text-[var(--accent-blue)]"
              />
              <span class="font-mono-code max-w-[180px] truncate">{att.name}</span>
              <button
                type="button"
                class="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                onclick={() => removeAttachment(att.id)}
                aria-label="Remove attachment"
              >
                <Icon name="x" size={11} />
              </button>
            </span>
          {/each}
        </div>
      {/if}

      <textarea
        bind:this={textareaEl}
        bind:value={draft}
        onkeydown={handleKeydown}
        disabled={Boolean(blockingWorkflow)}
        rows="1"
        placeholder={blockingWorkflow
          ? blockingWorkflow.status === 'awaiting_decision'
            ? 'HOLD GATE — decide above to continue'
            : blockingWorkflow.status === 'unknown'
              ? 'UNKNOWN STATE — confirm resume or abort above'
              : `RUNNING · ${blockingWorkflow.workflow_title}`
          : 'Message…'}
        class="block max-h-[220px] w-full resize-none bg-transparent px-4 pt-3 pb-2 text-[0.92rem] leading-relaxed text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)] disabled:cursor-not-allowed disabled:opacity-60"
      ></textarea>

      <!-- Bottom toolbar: Model Switcher + Attach + @File + Workflow + Send/Stop -->
      <div class="flex items-center justify-between gap-2 px-3 pb-2.5 pt-0.5">
        <div class="flex items-center gap-1.5">
          <!-- Model Switcher at bottom -->
          <div class="relative">
            <button
              type="button"
              class="flex items-center gap-1.5 whitespace-nowrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs transition hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
              onclick={() => {
                cockpit.workflowPickerOpen = false;
                cockpit.modelPickerOpen = !cockpit.modelPickerOpen;
              }}
              title="Switch model (Ctrl+M)"
            >
              <span class="h-2 w-2 shrink-0 rounded-full prov-dot-{cockpit.activeProvider.accent}"></span>
              <span class="font-medium text-[var(--text-primary)]">
                {cockpit.activeModel.display_name}
              </span>
              {#if cockpit.activeModel.supports_reasoning}
                <span
                  class="rounded bg-[var(--bg-hover)] px-1.5 py-[1px] text-[0.64rem] capitalize text-[var(--text-secondary)]"
                >
                  {cockpit.activeSession.reasoning_effort}
                </span>
              {/if}
              <Icon name="chevron-down" size={12} class="text-[var(--text-muted)]" />
            </button>

            {#if cockpit.modelPickerOpen}
              <ModelSelector />
            {/if}
          </div>

          {#key cockpit.activeSession.id}
            <Consult bind:draft blocked={Boolean(blockingWorkflow) || isStreaming} />
            {#if cockpit.isDesktop}<ContextPreview {draft} />{/if}
            <button class="rounded-md px-2 py-1 text-xs hover:bg-[var(--bg-hover)]" style:color={swarm ? 'var(--accent-blue)' : undefined}
              aria-pressed={swarm} disabled={isStreaming || Boolean(blockingWorkflow)}
              title="Split this task across parallel workers with independent verification"
              onclick={() => { draft = swarm ? draft.trimStart().slice(6).trimStart() : '/swarm ' + draft; textareaEl?.focus(); }}>/swarm</button>
          {/key}

          <input
            bind:this={fileInputEl}
            type="file"
            multiple
            class="hidden"
            onchange={(e) => {
              addFiles((e.currentTarget as HTMLInputElement).files);
              e.currentTarget.value = '';
            }}
          />
          <button
            type="button"
            disabled={cockpit.isDesktop || !cockpit.activeProvider.capabilities.supports_attachments}
            class="rounded-lg p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:cursor-not-allowed disabled:opacity-40"
            onclick={() => fileInputEl?.click()}
            title={cockpit.isDesktop
              ? 'File attachments coming soon'
              : cockpit.activeProvider.capabilities.supports_attachments
                ? 'Attach'
                : 'Active provider does not support attachments'}
            aria-label="Attach"
          >
            <Icon name="paperclip" size={14} />
          </button>

          {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
            <button
              type="button"
              class="rounded-lg px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              onclick={() => {
                draft = draft ? `${draft} @` : '@';
                textareaEl?.focus();
              }}
              title="Attach workspace file"
            >
              <span class="font-mono-code font-semibold">@</span>
            </button>

            <div class="relative">
              <button
                type="button"
                disabled={Boolean(blockingWorkflow)}
                class="flex items-center gap-1 whitespace-nowrap rounded-lg border px-2 py-1 text-xs font-medium transition {cockpit.workflowPickerOpen
                  ? 'border-[var(--accent-blue)] bg-[var(--accent-blue-soft)] text-[var(--accent-blue)]'
                  : 'border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'} disabled:opacity-45"
                onclick={() => {
                  cockpit.modelPickerOpen = false;
                  cockpit.workflowPickerOpen = !cockpit.workflowPickerOpen;
                }}
                title="Start Supervised Skill Chain"
              >
                <Icon name="layers" size={12} />
                <span>Chain</span>
              </button>

              {#if cockpit.workflowPickerOpen}
                <WorkflowLauncher
                  initialGoal={draft}
                  onStarted={() => {
                    draft = '';
                  }}
                />
              {/if}
            </div>
          {/if}
        </div>

        <div class="flex items-center gap-2">
          {#if isStreaming}
            <button
              type="button"
              class="flex items-center gap-1.5 rounded-lg bg-[var(--accent-red)] px-3 py-1.5 text-xs font-medium text-white transition hover:opacity-90"
              onclick={() =>
                blockingWorkflow
                  ? cockpit.abortWorkflow(blockingWorkflow.id)
                  : cockpit.cancelTurn()}
              title="Stop (Esc)"
            >
              <Icon name="square" size={11} />
              <span>Stop</span>
            </button>
          {:else}
            <button
              type="button"
              class="flex h-8 w-8 items-center justify-center rounded-lg bg-[var(--accent-primary)] text-[var(--text-inverse)] transition hover:bg-[var(--accent-primary-hover)] disabled:opacity-40"
              disabled={Boolean(blockingWorkflow) ||
                (!draft.trim() && attachments.length === 0) ||
                Boolean(unsupportedAttachmentWarning)}
              onclick={submit}
              title="Send"
              aria-label="Send"
            >
              <Icon name="send" size={15} />
            </button>
          {/if}
        </div>
      </div>
    </div>

    <!-- Compact numeric status strip (shown once session has turns or warm binding) -->
    {#if stats.turns > 0 || activeBinding}
      <div
        class="tabular-nums mt-2 flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-1 text-[0.68rem] text-[var(--text-muted)]"
        role="status"
      >
        <div class="flex items-center gap-2">
          {#if activeBinding}
            <span class="flex items-center gap-1.5">
              <span class="h-1.5 w-1.5 rounded-full bg-[var(--accent-green)]"></span>
              <span>#{activeBinding.last_synced_msg_seq}</span>
            </span>
            <span>·</span>
          {/if}
          <span>{stats.turns} {stats.turns === 1 ? 'turn' : 'turns'}</span>
        </div>

        <div class="flex items-center gap-2">
          <span>
            {formatTokens(stats.input)} in / {formatTokens(stats.output)} out
            {#if stats.cacheRead !== null}
              / {formatTokens(stats.cacheRead)} cached
            {/if}
            {#if stats.source === 'estimated'}
              <span class="ml-0.5 text-[var(--accent-amber)]">~est</span>
            {/if}
          </span>
          <span>·</span>
          <span
            class={stats.cacheRate !== null && stats.cacheRate >= 50
              ? 'font-medium text-[var(--accent-green)]'
              : ''}
          >
            {formatCacheRate(stats.cacheRate)}
          </span>
        </div>
      </div>
    {/if}
  </div>
</footer>
