<script lang="ts">
  import ChatGptUsage from './ChatGptUsage.svelte';
  import ToolApprovalPanel from './ToolApprovalPanel.svelte';
  import SwarmRoles from './SwarmRoles.svelte';
  import { swarmOptions } from '$lib/utils/swarmRoles';
  import SwarmStatus from './SwarmStatus.svelte';
  import ContextPreview from './ContextPreview.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type {
    AttachmentItem,
    PermissionOverride,
    PolicyAction
  } from '$lib/types/cockpit';
  import { formatCacheRate, formatTokens } from '$lib/utils/format';
  import Icon from './Icon.svelte';
  import ModelSelector from './ModelSelector.svelte';
  import Consult from './Consult.svelte';
  import {transport, type BoardRole} from '$lib/transport/client';
  import WorkflowLauncher from './WorkflowLauncher.svelte';

  let {
    draft = $bindable(''),
    attachments = $bindable<AttachmentItem[]>([])
  }: {
    draft?: string;
    attachments?: AttachmentItem[];
  } = $props();

  let textareaEl = $state<HTMLTextAreaElement | null>(null);
  let fileInputEl = $state<HTMLInputElement | null>(null);
  let isDragging = $state(false);
  let mentionIndex = $state(0);
  let permPickerOpen = $state(false);

  const PROFILE_KEYS = $derived.by(() => {
    const keys = Object.keys(cockpit.permissionProfiles);
    return keys.length > 0
      ? keys
      : ['read_only', 'workspace_edit_supervised', 'workspace_full', 'yolo'];
  });

  const OVERRIDE_FIELDS: Array<{ key: 'shell' | 'network' | 'git_write' | 'workspace_delete_move' | 'external_mcp'; label: string }> = [
    { key: 'shell', label: 'Shell' },
    { key: 'network', label: 'Network' },
    { key: 'git_write', label: 'Git write' },
    { key: 'workspace_delete_move', label: 'Delete/move' },
    { key: 'external_mcp', label: 'External MCP' }
  ];

  async function updateOverrideField(
    key: 'shell' | 'network' | 'git_write' | 'workspace_delete_move' | 'external_mcp',
    val: string
  ) {
    const session = cockpit.activeSession;
    if (!session.id) return;
    const prev = session.permission_overrides?.overrides ?? {};
    const next: PermissionOverride = { ...prev };
    if (val === '') {
      delete next[key];
    } else {
      next[key] = val as PolicyAction;
    }
    await cockpit.setSessionPermissions(
      session.id,
      session.permission_profile ?? null,
      next
    );
  }

  let isStreaming = $derived(cockpit.activeSession.status === 'streaming');
  let blockingWorkflow = $derived(
    cockpit.getSessionBlockingWorkflowRun(cockpit.activeSession.id)
  );
  let stats = $derived(cockpit.activeSessionStats);
  let activeBinding = $derived(cockpit.activeBinding);

  let composerState = $derived.by(() => {
    if (cockpit.providerStatus(cockpit.activeProvider) === 'PAUSED') return { label: 'PAUSED', tone: 'amber' as const };
    if (cockpit.activeSession.status === 'error') return { label: 'FAULT', tone: 'red' as const };
    if (blockingWorkflow?.status === 'awaiting_decision') return { label: 'GATE', tone: 'amber' as const };
    if (isStreaming) return { label: 'ACTIVE', tone: 'live' as const };
    if (blockingWorkflow?.status === 'running') return { label: 'CHAIN', tone: 'cyan' as const };
    const provider = cockpit.activeProvider;
    if (!provider.enabled || !provider.models.some(m => m.model_id === cockpit.activeSession.active_model))
      return { label: 'IDLE', tone: 'amber' as const };
    const label = cockpit.providerStatus(provider);
    return { label, tone: label === 'READY' ? 'nominal' as const : 'amber' as const };
  });

  let mentionMatch = $derived.by(() => {
    if (cockpit.activeSession.mode !== 'work' || !cockpit.activeWorkspace) return null;
    const match = draft.match(/(?:^|\s)@([^\s@]*)$/);
    return match ? match[1] : null;
  });

  let mentionCandidates = $derived.by(() => {
    if (mentionMatch === null || !cockpit.activeWorkspace) return [];
    const q = mentionMatch.toLowerCase();
    return cockpit.activeWorkspace.indexed_files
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
    const configure = draft.trim().match(/^\/configure(?:\s+([\s\S]*))?$/);
    if (configure && cockpit.isDesktop) {
      if (attachments.length) {
        cockpit.pushToast('Remove attachments before configuring a team.', 'warning');
        return;
      }
      cockpit.configureRequest = { session: cockpit.activeSession.id, goal: configure[1]?.trim() ?? '' };
      draft = '';
      return;
    }
    if (cockpit.providerStatus(cockpit.activeProvider) === 'PAUSED') {
      cockpit.pushToast(cockpit.activeProvider.health.message!, 'warning');
      cockpit.modelPickerOpen = true;
      return;
    }
    if (!cockpit.getModel(cockpit.activeProvider.id, cockpit.activeSession.active_model) ||
        !['READY', 'UNVERIFIED'].includes(cockpit.providerStatus(cockpit.activeProvider))) {
      if (!cockpit.healthyProviderCount) {
        cockpit.setupOpen = true;
        return;
      }
      cockpit.pushToast('Choose an available model before sending.', 'warning');
      cockpit.modelPickerOpen = true;
      return;
    }
    if (swarm && !swarmOptions(draft).task.trim()) {
      cockpit.pushToast('Describe the task after /swarm, or type /swarm board.', 'warning');
      return;
    }
    const text = draft;
    const id = cockpit.activeSession.id;
    const attached = [...attachments];
    draft = '';
    attachments = [];
    void cockpit.sendUserMessage(text, attached).then(sent => {
      if (!sent && !cockpit.composerDrafts.has(id) && cockpit.sessions.some((s) => s.id === id)) {
        cockpit.updateComposerDraft(id, { text, attachments: attached });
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

    <SwarmStatus />
    <ToolApprovalPanel />
    {#if swarm}
      <div class="mb-2 rounded-xl border border-[var(--accent-blue)]/40 bg-[var(--accent-blue-soft)] px-3 py-2 text-xs">
        <div class="flex items-center justify-between gap-2">
          <strong>Swarm · {cockpit.activeModel.display_name} leads</strong>
          <button class="text-[var(--accent-blue)]" onclick={() => cockpit.boardRequest = cockpit.activeSession.id}>Manage roles</button>
        </div>
        {#if rosterStatus === 'ready'}
          <SwarmRoles {roles} bind:command={draft} driver={cockpit.activeModel.display_name} />
        {:else}<span>{rosterStatus === 'loading' ? 'Loading…' : 'Board unavailable'}</span>{/if}
      </div>
    {/if}

    <!-- Composer surface -->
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
        aria-label="Message input"
        class="mc-well-input block max-h-[220px] w-full resize-none bg-transparent px-3.5 pt-2.5 pb-2 text-[14px] leading-[21px] text-[var(--text-primary)] outline-none disabled:cursor-not-allowed disabled:opacity-55"
      ></textarea>

      <!-- Well action strip -->
      <div
        class="relative flex items-center justify-between gap-2 border-t border-[var(--line)] bg-[var(--bg-surface)] px-2.5 py-1.5"
      >
        <div class="flex items-center gap-1.5">
          <!-- Model selector trigger -->
          <div class="relative">
            <button
              type="button"
              class="flex items-center gap-1.5 whitespace-nowrap rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs transition-colors duration-100 ease-out hover:border-[var(--border-interactive)]"
              onclick={() => {
                cockpit.workflowPickerOpen = false;
                cockpit.modelPickerOpen = !cockpit.modelPickerOpen;
              }}
              title="Switch model (Ctrl+M)"
            >
              {#if cockpit.activeModelReady}<span class="mc-lamp prov-dot-{cockpit.activeProvider.accent}"></span>{/if}
              <span class="text-[12px] font-medium text-[var(--text-primary)]">
                {cockpit.activeModelReady || cockpit.providerStatus(cockpit.activeProvider) === 'UNVERIFIED' ? cockpit.activeModel.display_name : 'Select a model'}
              </span>
              {#if cockpit.activeModelReady && cockpit.activeModel.supports_reasoning}
                <span
                  class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1 py-0 text-[10px] uppercase text-[var(--text-secondary)]"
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

          {#key cockpit.activeSession.id}
            <Consult bind:draft blocked={Boolean(blockingWorkflow) || isStreaming} />
            {#if cockpit.isDesktop}<ContextPreview {draft} />{/if}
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
          {#if !cockpit.isDesktop && cockpit.activeProvider.capabilities.supports_attachments}
            <button
              type="button"
              class="rounded-[var(--radius-ctrl)] border border-transparent p-1.5 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--line)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:cursor-not-allowed disabled:opacity-40"
              onclick={() => fileInputEl?.click()}
              aria-label="Attach"
            >
              <Icon name="paperclip" size={14} />
            </button>
          {/if}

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

            <div>
              <button
                type="button"
                disabled={Boolean(blockingWorkflow)}
                aria-expanded={cockpit.workflowPickerOpen}
                aria-haspopup="dialog"
                class="flex items-center gap-1 whitespace-nowrap rounded-[var(--radius-ctrl)] border px-2.5 py-1 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.workflowPickerOpen
                  ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                  : 'border-[var(--line)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'} disabled:opacity-45"
                onclick={() => {
                  cockpit.modelPickerOpen = false;
                  if (cockpit.workflowPickerOpen) cockpit.workflowPickerOpen = false;
                  else void cockpit.openWorkflowLauncher();
                }}
                title="Start Supervised Skill Chain"
              >
                <Icon name="layers" size={12} />
                <span>Chain</span>
              </button>

              {#if cockpit.workflowPickerOpen}
                {#key cockpit.launchTarget}
                  <WorkflowLauncher initialGoal={draft} />
                {/key}
              {/if}
            </div>
          {/if}
        </div>

        <div class="flex items-center gap-2">
          {#if cockpit.activeSession.mode === 'work'}
            <div class="relative">
              <button
                type="button"
                aria-expanded={permPickerOpen}
                class="flex items-center gap-1 whitespace-nowrap rounded-[var(--radius-ctrl)] border px-2 py-1.5 text-[11.5px] font-medium transition-colors duration-100 ease-out {cockpit.activeSession.permission_overrides
                  ? 'border-[var(--accent-paper-border)] bg-[var(--accent-paper-soft)] text-[var(--accent-paper)]'
                  : 'border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-interactive)] hover:text-[var(--text-primary)]'}"
                onclick={() => (permPickerOpen = !permPickerOpen)}
                title="Session permission profile and overrides"
              >
                <Icon name="shield" size={11} />
                <span class="mc-mono max-w-[110px] truncate">
                  {cockpit.activeSession.permission_profile ?? cockpit.defaultPermissionProfile ?? 'auto'}
                </span>
                {#if cockpit.activeSession.permission_overrides}
                  <span class="mc-mono text-[10px]">*</span>
                {/if}
              </button>

              {#if permPickerOpen}
                <div
                  class="absolute right-0 bottom-full z-30 mb-1.5 w-72 rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-3 text-xs shadow-lg"
                  role="dialog"
                  aria-label="Session permissions"
                >
                  <div class="mb-2 flex items-center justify-between">
                    <span class="mc-label text-[10px] text-[var(--text-muted)]">SESSION PERMISSIONS</span>
                    <button
                      type="button"
                      class="text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      onclick={() => (permPickerOpen = false)}
                    >
                      Close
                    </button>
                  </div>
                  <label class="block text-[11px] text-[var(--text-secondary)]">
                    Profile
                    <select
                      value={cockpit.activeSession.permission_profile ?? ''}
                      onchange={(e) =>
                        void cockpit.setSessionPermissions(
                          cockpit.activeSession.id,
                          e.currentTarget.value || null
                        )}
                      class="mc-mono mt-1 w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)]"
                    >
                      <option value="">Default ({cockpit.defaultPermissionProfile ?? 'auto'})</option>
                      {#each PROFILE_KEYS as key (key)}
                        <option value={key}>{key}</option>
                      {/each}
                    </select>
                  </label>
                  <div class="mt-2.5 space-y-1.5 border-t border-[var(--line)] pt-2">
                    <div class="mc-label text-[9.5px] text-[var(--text-muted)]">SESSION OVERRIDES</div>
                    {#each OVERRIDE_FIELDS as field (field.key)}
                      <div class="flex items-center justify-between gap-2 text-[11px]">
                        <span class="text-[var(--text-secondary)]">{field.label}</span>
                        <select
                          aria-label={`Override ${field.label}`}
                          value={cockpit.activeSession.permission_overrides?.overrides?.[field.key] ?? ''}
                          onchange={(e) => void updateOverrideField(field.key, e.currentTarget.value)}
                          class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[11px] text-[var(--text-primary)]"
                        >
                          <option value="">Inherit</option>
                          <option value="allow">Allow</option>
                          <option value="ask">Ask</option>
                          <option value="deny">Deny</option>
                        </select>
                      </div>
                    {/each}
                  </div>
                  {#if cockpit.activeSession.permission_profile || cockpit.activeSession.permission_overrides}
                    <button
                      type="button"
                      onclick={() => void cockpit.clearSessionPermissions(cockpit.activeSession.id)}
                      class="mt-2.5 w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] py-1 text-[11px] text-[var(--accent-red)] hover:bg-[var(--bg-hover)]"
                    >
                      Reset session permissions
                    </button>
                  {/if}
                </div>
              {/if}
            </div>

            <button
              type="button"
              class="flex w-[88px] shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-[var(--radius-ctrl)] border py-1.5 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.activeSession
                .approval_policy === 'yolo'
                ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
                : 'border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:border-[var(--border-interactive)] hover:text-[var(--text-primary)]'}"
              onclick={() =>
                cockpit.setApprovalPolicy(
                  cockpit.activeSession.approval_policy === 'manual' ? 'yolo' : 'manual'
                )}
              title={cockpit.activeSession.approval_policy === 'yolo'
                ? 'Permissions: YOLO (auto-approve tool actions)'
                : 'Permissions: Manual (AGY asks before changes and external tools)'}
            >
              <Icon name={cockpit.activeSession.approval_policy === 'yolo' ? 'zap' : 'shield'} size={12} />
              <span>{cockpit.activeSession.approval_policy === 'yolo' ? 'YOLO' : 'Manual'}</span>
            </button>
          {/if}

          {#if isStreaming}
            <button
              type="button"
              class="flex min-w-[78px] items-center justify-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-danger-bg)] px-3 py-1.5 text-[12px] font-semibold text-[var(--btn-danger-text)] transition-opacity duration-100 ease-out hover:opacity-90"
              disabled={!!blockingWorkflow && cockpit.pendingRunActions.has(blockingWorkflow.id)}
              onclick={() => cockpit.stopActiveTurn()}
              title="Stop (Esc)"
            >
              <Icon name="square" size={10} />
              <span>Stop</span>
            </button>
          {:else}
            <button
              type="button"
              class="flex min-w-[78px] items-center justify-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3 py-1.5 text-[12px] font-semibold text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-35"
              disabled={Boolean(blockingWorkflow) ||
                (!draft.trim() && attachments.length === 0) ||
                Boolean(unsupportedAttachmentWarning)}
              onclick={submit}
              title="Send"
              aria-label="Send"
            >
              <Icon name="send" size={12} />
              <span>Send</span>
            </button>
          {/if}
        </div>
      </div>
    </div>

    <!-- Bottom telemetry status bar -->
    <div
      class="mc-mono mt-2 flex flex-wrap items-center justify-between gap-x-3 gap-y-1 border-t border-[var(--line)] pt-1.5 text-[11px] tracking-[0.02em] text-[var(--text-muted)]"
      role="status"
    >
      <div class="flex flex-wrap items-center gap-1.5">
        {#if cockpit.activeModelReady}
          <span class="text-[var(--text-secondary)]">
            {cockpit.activeProvider.name} · {cockpit.activeModel.display_name}
          </span>
          <span>·</span>
          {#if cockpit.activeProvider.transport === 'chatgpt_plan'}
            <span>Using ChatGPT plan</span>
            <ChatGptUsage />
          {:else if activeBinding}
            <span class="flex items-center gap-1 text-[var(--accent-green)]">
              <span class="mc-lamp bg-[var(--accent-green)]"></span>
              <span>SYNC #{activeBinding.last_synced_msg_seq}</span>
            </span>
          {:else}
            <span>Unbound</span>
          {/if}
          <span>·</span>
        {/if}
        {#if stats.turns > 0}
          <span>
            {stats.turns}T · {formatTokens(stats.input)} in · {formatTokens(stats.output)} out
            {#if stats.cacheRead !== null}
              · {formatTokens(stats.cacheRead)} cache
            {/if}
            {#if stats.source === 'estimated'}
              <span class="ml-0.5 text-[var(--accent-amber-badge)]">~est</span>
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
          <span>0 turns · 0 tok</span>
        {/if}
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <span
          class="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.06em] {composerState.tone === 'live' ||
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
      </div>
    </div>
  </div>
</footer>
