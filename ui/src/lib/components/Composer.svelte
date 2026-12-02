<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { AttachmentItem } from '$lib/types/cockpit';
  import { formatCacheRate, formatTokens, quickHashHex } from '$lib/utils/format';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import ModelSelector from './ModelSelector.svelte';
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

  let sessionChecksum = $derived(
    quickHashHex(
      `${cockpit.activeSession.id}:${cockpit.activeSession.active_provider}:${cockpit.activeSession.active_model}:${cockpit.activeSession.messages.length}`
    )
      .slice(0, 4)
      .toUpperCase()
  );

  let sessionFolio = $derived(
    String(
      Math.max(
        1,
        cockpit.sessions.findIndex((s) => s.id === cockpit.activeSession.id) + 1
      )
    ).padStart(3, '0')
  );

  let composerMeta = $derived.by(() => {
    const parts = [cockpit.activeSession.mode === 'work' ? 'WORK' : 'CHAT'];
    if (cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace) {
      parts.push(cockpit.activeWorkspace.name.toUpperCase());
    }
    if (cockpit.activeModel.supports_reasoning) {
      parts.push(cockpit.activeSession.reasoning_effort.toUpperCase());
    }
    return parts.join(' · ');
  });

  let composerState = $derived.by(() => {
    if (cockpit.activeSession.status === 'error') return { label: 'FAULT', tone: 'red' as const };
    if (blockingWorkflow?.status === 'awaiting_decision') return { label: 'GATE', tone: 'amber' as const };
    if (isStreaming) return { label: 'ACTIVE', tone: 'live' as const };
    if (blockingWorkflow?.status === 'running') return { label: 'CHAIN', tone: 'cyan' as const };
    return { label: 'READY', tone: 'nominal' as const };
  });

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

  function submit() {
    if (isStreaming || blockingWorkflow || unsupportedAttachmentWarning) return;
    if (!draft.trim() && attachments.length === 0) return;
    const text = draft;
    const attached = [...attachments];
    draft = '';
    attachments = [];
    cockpit.sendUserMessage(text, attached);
  }

  function handleKeydown(e: KeyboardEvent) {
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
  class="shrink-0 border-t border-[var(--border-strong)] bg-[var(--bg-canvas)] px-5 pt-2.5 pb-2 sm:px-8 nasa-manual-pad"
>
  <div class="relative mx-auto w-full max-w-[820px]">
    {#if mentionCandidates.length > 0}
      <div
        class="absolute bottom-full left-0 z-20 mb-1.5 w-full max-w-md overflow-hidden rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-1"
        style="box-shadow: var(--shadow-popover);"
      >
        {#each mentionCandidates as file, idx (file)}
          <button
            type="button"
            class="flex w-full items-center gap-2 border-l-2 px-2.5 py-1.5 text-left text-xs transition-colors duration-100 ease-out {idx ===
            mentionIndex
              ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
              : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
            onclick={() => pickMention(file)}
          >
            <Icon name="file-code" size={12} class="text-[var(--accent-paper)]" />
            <span class="mc-mono truncate text-[11.5px]">{file}</span>
          </button>
        {/each}
      </div>
    {/if}

    {#if unsupportedAttachmentWarning}
      <div
        class="mb-2 flex items-center gap-2 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] border-l-2 border-l-[var(--accent-amber)] bg-[var(--accent-amber-soft)] px-3 py-1.5 text-xs text-[var(--accent-amber-badge)]"
      >
        <Icon name="alert" size={13} />
        <span class="mc-mono text-[11px]">{unsupportedAttachmentWarning}</span>
      </div>
    {/if}

    <!-- FIG. 02 — COMMAND INPUT -->
    <FigurePlate
      fig="FIG. 02"
      title="COMMAND INPUT"
      meta={composerMeta}
      code="CKPT-001/02"
      class="mb-2"
    />

    <!-- Single hairline-bordered composer well -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="relative rounded-[var(--radius-panel)] border transition-colors duration-100 ease-out {isDragging
        ? 'border-[var(--accent-paper)] bg-[var(--accent-paper-soft)]'
        : 'border-[var(--border-strong)] bg-[var(--bg-input)] focus-within:border-[var(--border-focus)]'}"
      ondragover={(e) => {
        e.preventDefault();
        isDragging = true;
      }}
      ondragleave={() => (isDragging = false)}
      ondrop={handleDrop}
    >
      {#if isDragging}
        <div
          class="mc-label pointer-events-none absolute inset-0 z-10 flex items-center justify-center bg-[var(--bg-elevated)]/95 text-[var(--accent-paper)]"
        >
          DROP TO ATTACH
        </div>
      {/if}

      {#if attachments.length > 0}
        <div class="flex flex-wrap gap-1.5 border-b border-[var(--line)] px-3 py-2">
          {#each attachments as att (att.id)}
            <span
              class="mc-mono inline-flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)]"
            >
              <Icon
                name={att.kind === 'image' ? 'image' : 'file-code'}
                size={11}
                class="text-[var(--accent-paper)]"
              />
              <span class="max-w-[180px] truncate">{att.name}</span>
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
            ? 'GATE HOLD'
            : `CHAIN ACTIVE · ${blockingWorkflow.workflow_title}`
          : 'INPUT…'}
        aria-label="Message input"
        class="mc-well-input block max-h-[220px] w-full resize-none bg-transparent px-3.5 pt-2.5 pb-2 text-[14px] leading-[20px] text-[var(--text-primary)] outline-none placeholder:font-mono placeholder:text-[12px] placeholder:tracking-[0.06em] placeholder:text-[var(--text-muted)] disabled:cursor-not-allowed disabled:opacity-55"
      ></textarea>

      <!-- Well action strip -->
      <div
        class="flex items-center justify-between gap-2 border-t border-[var(--line)] bg-[var(--bg-surface)] px-2.5 py-1.5"
      >
        <div class="flex items-center gap-1.5">
          <!-- Model selector trigger -->
          <div class="relative">
            <button
              type="button"
              class="flex items-center gap-1.5 whitespace-nowrap rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2 py-1 text-xs transition-colors duration-100 ease-out hover:border-[var(--border-interactive)]"
              onclick={() => {
                cockpit.workflowPickerOpen = false;
                cockpit.modelPickerOpen = !cockpit.modelPickerOpen;
              }}
              title="Switch model (Ctrl+M)"
            >
              <span class="mc-lamp prov-dot-{cockpit.activeProvider.accent}"></span>
              <span class="mc-mono text-[11px] font-medium uppercase tracking-[0.03em] text-[var(--text-primary)]">
                {cockpit.activeModel.display_name}
              </span>
              {#if cockpit.activeModel.supports_reasoning}
                <span
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1 py-0 text-[9.5px] uppercase text-[var(--text-secondary)]"
                >
                  {cockpit.activeSession.reasoning_effort}
                </span>
              {/if}
              <Icon name="chevron-down" size={11} class="text-[var(--text-muted)]" />
            </button>

            {#if cockpit.modelPickerOpen}
              <ModelSelector />
            {/if}
          </div>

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
            class="rounded-[var(--radius-ctrl)] border border-transparent p-1.5 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--line)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            onclick={() => fileInputEl?.click()}
            title="Attach"
            aria-label="Attach"
          >
            <Icon name="paperclip" size={13} />
          </button>

          {#if cockpit.activeSession.mode === 'work' && cockpit.activeWorkspace}
            <button
              type="button"
              class="mc-mono rounded-[var(--radius-ctrl)] border border-transparent px-1.5 py-1 text-xs font-semibold text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--line)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              onclick={() => {
                draft = draft ? `${draft} @` : '@';
                textareaEl?.focus();
              }}
              title="Attach workspace file"
              aria-label="Attach workspace file"
            >
              @
            </button>

            <div class="relative">
              <button
                type="button"
                disabled={Boolean(blockingWorkflow)}
                class="mc-label flex items-center gap-1 whitespace-nowrap rounded-[var(--radius-ctrl)] border px-2 py-1 text-[10px] transition-colors duration-100 ease-out {cockpit.workflowPickerOpen
                  ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                  : 'border-[var(--line)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'} disabled:opacity-45"
                onclick={() => {
                  cockpit.modelPickerOpen = false;
                  cockpit.workflowPickerOpen = !cockpit.workflowPickerOpen;
                }}
                title="Start Supervised Skill Chain"
              >
                <Icon name="layers" size={11} />
                <span>CHAIN</span>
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
              class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-danger-bg)] px-3 py-1.5 text-[10.5px] text-[var(--btn-danger-text)] transition-opacity duration-100 ease-out hover:opacity-90"
              onclick={() =>
                blockingWorkflow
                  ? cockpit.abortWorkflow(blockingWorkflow.id)
                  : cockpit.cancelTurn()}
              title="Stop (Esc)"
            >
              <Icon name="square" size={10} />
              <span>STOP</span>
            </button>
          {:else}
            <button
              type="button"
              class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3 py-1.5 text-[10.5px] text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-35"
              disabled={Boolean(blockingWorkflow) ||
                (!draft.trim() && attachments.length === 0) ||
                Boolean(unsupportedAttachmentWarning)}
              onclick={submit}
              title="Send"
              aria-label="Send"
            >
              <Icon name="send" size={12} />
              <span>SEND</span>
            </button>
          {/if}
        </div>
      </div>
    </div>

    <!-- Bottom spec-callout telemetry bar + Checksum / Folio footer -->
    <div
      class="mc-mono mt-2 flex flex-wrap items-center justify-between gap-x-3 gap-y-1 border-t border-[var(--line)] pt-1.5 text-[10px] uppercase tracking-[0.06em] text-[var(--text-muted)]"
      role="status"
    >
      <div class="flex flex-wrap items-center gap-1.5">
        <span class="text-[var(--text-secondary)]">
          {cockpit.activeProvider.name} · {cockpit.activeModel.display_name}
        </span>
        <span>·</span>
        {#if activeBinding}
          <span class="flex items-center gap-1 text-[var(--accent-green)]">
            <span class="mc-lamp bg-[var(--accent-green)]"></span>
            <span>SYNC #{activeBinding.last_synced_msg_seq}</span>
          </span>
        {:else}
          <span>UNBOUND</span>
        {/if}
        <span>·</span>
        {#if stats.turns > 0}
          <span>
            {stats.turns}T · {formatTokens(stats.input)} IN · {formatTokens(stats.output)} OUT
            {#if stats.cacheRead !== null}
              · {formatTokens(stats.cacheRead)} CACHE
            {/if}
            {#if stats.source === 'estimated'}
              <span class="ml-0.5 text-[var(--accent-amber-badge)]">~EST</span>
            {/if}
          </span>
          <span>·</span>
          <span
            class={stats.cacheRate !== null && stats.cacheRate >= 50
              ? 'font-semibold text-[var(--accent-green)]'
              : ''}
          >
            {formatCacheRate(stats.cacheRate)}
          </span>
        {:else}
          <span>0T · 0 TOK</span>
        {/if}
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <span
          class="flex items-center gap-1 font-semibold {composerState.tone === 'live' ||
          composerState.tone === 'cyan'
            ? 'text-[var(--accent-paper)]'
            : composerState.tone === 'amber'
              ? 'text-[var(--accent-amber-badge)]'
              : composerState.tone === 'red'
                ? 'text-[var(--accent-red)]'
                : 'text-[var(--text-secondary)]'}"
        >
          <span
            class="mc-lamp {composerState.tone === 'live'
              ? 'mc-lamp-live animate-pulse-dot'
              : composerState.tone === 'cyan'
                ? 'bg-[var(--accent-paper)]'
                : composerState.tone === 'amber'
                  ? 'bg-[var(--accent-amber)]'
                  : composerState.tone === 'red'
                    ? 'bg-[var(--accent-red)]'
                    : 'bg-[var(--accent-green)]'}"
          ></span>
          <span>{composerState.label}</span>
        </span>
        <span>·</span>
        <span class="text-[var(--text-secondary)]">
          FOLIO {sessionFolio} · CKSM {sessionChecksum}
        </span>
      </div>
    </div>
  </div>
</footer>
