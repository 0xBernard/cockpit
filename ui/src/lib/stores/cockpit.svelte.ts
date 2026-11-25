import {
  INITIAL_PROVIDERS,
  INITIAL_QUOTAS,
  INITIAL_SESSIONS,
  INITIAL_USAGE_EVENTS,
  INITIAL_WORKSPACES
} from '$lib/data/seed';
import { transport, type StreamController } from '$lib/transport/client';
import type {
  ActiveView,
  ApprovalPolicy,
  AttachmentItem,
  Message,
  Mode,
  ModelSpec,
  ProviderProfile,
  ProviderQuota,
  ReasoningEffort,
  RightDrawerTab,
  Session,
  SessionBinding,
  ThemePreference,
  ToastNotice,
  ToolInvocation,
  TurnEvent,
  UsageEvent,
  Workspace
} from '$lib/types/cockpit';
import { computeCacheHitRate, quickHashHex } from '$lib/utils/format';

const STORAGE_THEME_KEY = 'cockpit.theme.v1';

class CockpitStore {
  // Core domain state
  providers = $state<ProviderProfile[]>(structuredClone(INITIAL_PROVIDERS));
  workspaces = $state<Workspace[]>(structuredClone(INITIAL_WORKSPACES));
  sessions = $state<Session[]>(structuredClone(INITIAL_SESSIONS));
  usageEvents = $state<UsageEvent[]>(structuredClone(INITIAL_USAGE_EVENTS));
  quotas = $state<ProviderQuota[]>(structuredClone(INITIAL_QUOTAS));

  // Navigation & layout state
  activeView = $state<ActiveView>('chat');
  activeSessionId = $state<string>(INITIAL_SESSIONS[0].id);
  workspaceFilter = $state<string>('all'); // 'all' | 'chat' | workspace.id
  sidebarSearch = $state('');
  sidebarCollapsed = $state(false);
  projectsSectionOpen = $state(true);
  chatsSectionOpen = $state(true);
  limitsSectionOpen = $state(true);
  expandedProjects = $state<Record<string, boolean>>({ 'ws-cockpit': true });
  rightDrawerOpen = $state(false);
  rightDrawerTab = $state<RightDrawerTab>('subagents');
  selectedSubagentId = $state<string | null>(null);

  // Popovers & modals
  modelPickerOpen = $state(false);
  settingsOpen = $state(false);
  commandPaletteOpen = $state(false);

  // Preferences
  theme = $state<ThemePreference>('dark');
  defaultApprovalPolicy = $state<ApprovalPolicy>('manual');

  // Runtime & notifications
  isDesktop = $state(transport.isDesktop);
  checkingProviderId = $state<string | null>(null);
  checkingQuotas = $state(false);
  toasts = $state<ToastNotice[]>([]);

  private activeControllers = new Map<string, StreamController>();

  // Derived getters
  get activeSession(): Session {
    return this.sessions.find((s) => s.id === this.activeSessionId) ?? this.sessions[0];
  }

  get activeWorkspace(): Workspace | null {
    const wsId = this.activeSession?.workspace_id;
    if (!wsId) return null;
    return this.workspaces.find((w) => w.id === wsId) ?? null;
  }

  get activeProvider(): ProviderProfile {
    const s = this.activeSession;
    return this.providers.find((p) => p.id === s?.active_provider) ?? this.providers[0];
  }

  get activeModel(): ModelSpec {
    const p = this.activeProvider;
    const s = this.activeSession;
    return p.models.find((m) => m.model_id === s?.active_model) ?? p.models[0];
  }

  get activeBinding(): SessionBinding | null {
    const s = this.activeSession;
    const p = this.activeProvider;
    if (!s) return null;
    return (
      s.bindings.find(
        (b) =>
          b.invalidated_at === null &&
          b.provider_id === s.active_provider &&
          b.transport_kind === p.transport &&
          b.model_id === s.active_model
      ) ?? null
    );
  }

  get unattachedChats(): Session[] {
    const q = this.sidebarSearch.trim().toLowerCase();
    return [...this.sessions]
      .filter((s) => {
        if (s.workspace_id !== null) return false;
        if (!q) return true;
        return (
          s.title.toLowerCase().includes(q) ||
          s.active_model.toLowerCase().includes(q) ||
          s.messages.some((m) => m.content_md.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime());
  }

  getProjectSessions(workspaceId: string): Session[] {
    const q = this.sidebarSearch.trim().toLowerCase();
    return [...this.sessions]
      .filter((s) => {
        if (s.workspace_id !== workspaceId) return false;
        if (!q) return true;
        return (
          s.title.toLowerCase().includes(q) ||
          s.active_model.toLowerCase().includes(q) ||
          s.messages.some((m) => m.content_md.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime());
  }

  toggleProjectExpanded(workspaceId: string) {
    this.expandedProjects = {
      ...this.expandedProjects,
      [workspaceId]: !this.expandedProjects[workspaceId]
    };
  }

  async refreshQuotas() {
    if (this.checkingQuotas) return;
    this.checkingQuotas = true;
    try {
      this.quotas = await transport.checkProviderQuotas();
    } finally {
      this.checkingQuotas = false;
    }
  }

  getQuota(providerId: string): ProviderQuota | undefined {
    return this.quotas.find((q) => q.provider_id === providerId);
  }

  get filteredSessions(): Session[] {
    const q = this.sidebarSearch.trim().toLowerCase();
    return [...this.sessions]
      .filter((s) => {
        if (this.workspaceFilter === 'chat' && s.mode !== 'chat') return false;
        if (
          this.workspaceFilter !== 'all' &&
          this.workspaceFilter !== 'chat' &&
          s.workspace_id !== this.workspaceFilter
        ) {
          return false;
        }
        if (!q) return true;
        return (
          s.title.toLowerCase().includes(q) ||
          s.active_model.toLowerCase().includes(q) ||
          s.active_provider.toLowerCase().includes(q) ||
          s.messages.some((m) => m.content_md.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime());
  }

  get activeSessionSubagents(): ToolInvocation[] {
    const s = this.activeSession;
    if (!s) return [];
    const list: ToolInvocation[] = [];
    for (const msg of s.messages) {
      for (const inv of msg.tool_invocations) {
        if (inv.is_subagent) list.push(inv);
      }
    }
    return list;
  }

  get selectedSubagent(): ToolInvocation | null {
    const list = this.activeSessionSubagents;
    if (list.length === 0) return null;
    return list.find((s) => s.id === this.selectedSubagentId) ?? list[list.length - 1];
  }

  get activeSessionStats() {
    const s = this.activeSession;
    if (!s) {
      return {
        turns: 0,
        input: null as number | null,
        output: null as number | null,
        cacheRead: null as number | null,
        cacheRate: null as number | null,
        source: 'unavailable' as 'exact' | 'estimated' | 'unavailable'
      };
    }
    let turns = 0;
    let input = 0;
    let output = 0;
    let cacheRead = 0;
    let hasInput = false;
    let hasOutput = false;
    let hasCache = false;
    let hasEstimated = false;
    let hasExact = false;

    for (const m of s.messages) {
      if (m.role !== 'assistant') continue;
      turns++;
      if (!m.usage) continue;
      if (m.usage.usage_source === 'exact') hasExact = true;
      if (m.usage.usage_source === 'estimated') hasEstimated = true;
      if (m.usage.input_tokens !== null) {
        input += m.usage.input_tokens;
        hasInput = true;
      }
      if (m.usage.output_tokens !== null) {
        output += m.usage.output_tokens;
        hasOutput = true;
      }
      if (m.usage.cache_read_tokens !== null) {
        cacheRead += m.usage.cache_read_tokens;
        hasCache = true;
      }
    }

    const totalInput = hasInput ? input : null;
    const totalOutput = hasOutput ? output : null;
    const totalCache = hasCache ? cacheRead : null;

    return {
      turns,
      input: totalInput,
      output: totalOutput,
      cacheRead: totalCache,
      cacheRate: computeCacheHitRate(totalInput, totalCache),
      source: hasExact ? ('exact' as const) : hasEstimated ? ('estimated' as const) : ('unavailable' as const)
    };
  }

  get healthyProviderCount(): number {
    return this.providers.filter((p) => p.health.reachable).length;
  }

  // Initialization
  initTheme() {
    if (typeof window === 'undefined') return;
    const saved = window.localStorage.getItem(STORAGE_THEME_KEY) as ThemePreference | null;
    if (saved === 'dark' || saved === 'light' || saved === 'system') {
      this.theme = saved;
    }
    this.applyTheme();
  }

  setTheme(pref: ThemePreference) {
    this.theme = pref;
    if (typeof window !== 'undefined') {
      window.localStorage.setItem(STORAGE_THEME_KEY, pref);
    }
    this.applyTheme();
  }

  applyTheme() {
    if (typeof document === 'undefined') return;
    const resolved =
      this.theme === 'system'
        ? window.matchMedia('(prefers-color-scheme: light)').matches
          ? 'light'
          : 'dark'
        : this.theme;
    document.documentElement.dataset.theme = resolved;
  }

  toggleThemeQuick() {
    const currentResolved =
      typeof document !== 'undefined' ? document.documentElement.dataset.theme : 'dark';
    this.setTheme(currentResolved === 'dark' ? 'light' : 'dark');
  }

  // Helpers
  getProvider(providerId: string | null): ProviderProfile | undefined {
    if (!providerId) return undefined;
    return this.providers.find((p) => p.id === providerId);
  }

  getModel(providerId: string | null, modelId: string | null): ModelSpec | undefined {
    if (!providerId || !modelId) return undefined;
    return this.getProvider(providerId)?.models.find((m) => m.model_id === modelId);
  }

  getWorkspace(workspaceId: string | null): Workspace | undefined {
    if (!workspaceId) return undefined;
    return this.workspaces.find((w) => w.id === workspaceId);
  }

  pushToast(message: string, tone: ToastNotice['tone'] = 'info') {
    const id = `toast-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    this.toasts = [...this.toasts, { id, tone, message }];
    setTimeout(() => {
      this.toasts = this.toasts.filter((t) => t.id !== id);
    }, 3600);
  }

  // Session lifecycle
  selectSession(sessionId: string) {
    this.activeSessionId = sessionId;
    this.activeView = 'chat';
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session?.mode === 'chat') {
      this.rightDrawerOpen = false;
    }
    const subs = this.activeSessionSubagents;
    this.selectedSubagentId = subs.length > 0 ? subs[subs.length - 1].id : null;
  }

  createSession(mode: Mode, workspaceId?: string | null) {
    const ws =
      mode === 'work'
        ? this.getWorkspace(
            workspaceId ??
              (this.workspaceFilter !== 'all' && this.workspaceFilter !== 'chat'
                ? this.workspaceFilter
                : this.workspaces[0]?.id ?? null)
          )
        : undefined;

    const providerId = ws?.default_provider ?? 'gemini';
    const modelId = ws?.default_model ?? 'gemini-4-neon-high';
    const nowIso = new Date().toISOString();
    const newSession: Session = {
      id: `sess-${Date.now().toString(36)}`,
      workspace_id: ws?.id ?? null,
      mode,
      approval_policy: this.defaultApprovalPolicy,
      title: mode === 'work' ? `New ${ws?.name ?? 'work'} session` : 'New chat',
      active_provider: providerId,
      active_model: modelId,
      reasoning_effort: this.getProvider(providerId)?.default_effort ?? 'high',
      status: 'idle',
      created_at: nowIso,
      updated_at: nowIso,
      messages: [],
      bindings: []
    };

    this.sessions = [newSession, ...this.sessions];
    this.activeSessionId = newSession.id;
    this.activeView = 'chat';
    if (ws) {
      this.expandedProjects = { ...this.expandedProjects, [ws.id]: true };
    }
    this.rightDrawerOpen = mode === 'work';
    this.rightDrawerTab = 'memory';
    this.selectedSubagentId = null;
    return newSession;
  }

  renameSession(sessionId: string, title: string) {
    const clean = title.trim();
    if (!clean) return;
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session) {
      session.title = clean;
      session.updated_at = new Date().toISOString();
    }
  }

  deleteSession(sessionId: string) {
    this.cancelTurn(sessionId);
    const remaining = this.sessions.filter((s) => s.id !== sessionId);
    if (remaining.length === 0) {
      this.sessions = [];
      this.createSession('chat');
      return;
    }
    this.sessions = remaining;
    if (this.activeSessionId === sessionId) {
      this.activeSessionId = remaining[0].id;
    }
  }

  /**
   * Enforces Architecture §6 mode transition semantics:
   * - Chat -> Work: attaches workspace & prepares Tier 1 seed on next turn.
   * - Work -> Chat: opens a clean new Chat session (never leaks repo state into Chat).
   */
  switchMode(targetMode: Mode, workspaceId?: string) {
    const session = this.activeSession;
    if (!session || session.mode === targetMode) return;

    if (targetMode === 'chat') {
      this.createSession('chat');
      this.pushToast('Opened a clean Chat session (Work context isolated).', 'info');
      return;
    }

    const ws = this.getWorkspace(workspaceId ?? this.workspaces[0]?.id ?? null);
    if (!ws) return;
    session.mode = 'work';
    session.workspace_id = ws.id;
    session.updated_at = new Date().toISOString();
    this.rightDrawerOpen = true;
    this.rightDrawerTab = 'memory';
    this.pushToast(`Upgraded to Work mode on ${ws.name} — Tier 1 memory will seed next turn.`, 'success');
  }

  setApprovalPolicy(policy: ApprovalPolicy) {
    const session = this.activeSession;
    if (!session) return;
    session.approval_policy = policy;
    this.pushToast(
      policy === 'yolo'
        ? 'Approval set to YOLO (auto-approve CLI workspace tools).'
        : 'Approval set to Manual (CLI approval prompts active).',
      'info'
    );
  }

  /**
   * Inline mid-conversation model switching (§3 & §11.5).
   * Preserves thread history and inserts a handoff divider when messages exist.
   */
  selectModel(providerId: string, modelId: string, effort?: ReasoningEffort) {
    const session = this.activeSession;
    if (!session) return;

    const prevProvider = session.active_provider;
    const prevModel = session.active_model;
    const targetProvider = this.getProvider(providerId);
    if (!targetProvider) return;

    session.active_provider = providerId;
    session.active_model = modelId;
    if (effort) {
      session.reasoning_effort = effort;
    } else if (targetProvider.default_effort) {
      session.reasoning_effort = targetProvider.default_effort;
    }

    if ((prevProvider !== providerId || prevModel !== modelId) && session.messages.length > 0) {
      const existingWarm = session.bindings.find(
        (b) =>
          b.invalidated_at === null &&
          b.provider_id === providerId &&
          b.transport_kind === targetProvider.transport &&
          b.model_id === modelId
      );
      const lastSeq = session.messages[session.messages.length - 1]?.seq ?? 0;
      const modelDisplay = this.getModel(providerId, modelId)?.display_name ?? modelId;

      const handoffMsg: Message = {
        id: `msg-handoff-${Date.now().toString(36)}`,
        session_id: session.id,
        seq: lastSeq + 1,
        role: 'handoff',
        provider_id: providerId,
        transport_kind: targetProvider.transport,
        model_id: modelId,
        content_md: `Switched to ${targetProvider.name} · ${modelDisplay}`,
        reasoning_md: null,
        attachments: [],
        tool_invocations: [],
        warnings: [],
        usage: null,
        stop_reason: null,
        created_at: new Date().toISOString(),
        handoff_meta: {
          from_provider: prevProvider,
          from_model: prevModel,
          to_provider: providerId,
          to_model: modelId,
          reused_binding: Boolean(existingWarm),
          synced_from_seq: existingWarm ? existingWarm.last_synced_msg_seq : lastSeq
        }
      };

      session.messages.push(handoffMsg);
      session.updated_at = handoffMsg.created_at;
    }

    this.modelPickerOpen = false;
  }

  setReasoningEffort(effort: ReasoningEffort) {
    const session = this.activeSession;
    if (!session) return;
    session.reasoning_effort = effort;
  }

  // Turn streaming
  sendUserMessage(text: string, attachments: AttachmentItem[] = []) {
    const session = this.activeSession;
    if (!session || session.status === 'streaming') return;
    const clean = text.trim();
    if (!clean && attachments.length === 0) return;

    const nowIso = new Date().toISOString();
    const nextSeq = (session.messages[session.messages.length - 1]?.seq ?? 0) + 1;

    // Auto-title fresh sessions from first user prompt
    if (session.messages.length === 0 && clean) {
      session.title = clean.length > 54 ? `${clean.slice(0, 54).trim()}…` : clean;
    }

    const userMsg: Message = {
      id: `msg-u-${Date.now().toString(36)}`,
      session_id: session.id,
      seq: nextSeq,
      role: 'user',
      provider_id: null,
      model_id: null,
      content_md: clean,
      reasoning_md: null,
      attachments: [...attachments],
      tool_invocations: [],
      warnings: [],
      usage: null,
      stop_reason: null,
      created_at: nowIso
    };

    const provider = this.activeProvider;
    const model = this.activeModel;
    const warmBinding = this.activeBinding;

    const assistantMsg: Message = {
      id: `msg-a-${Date.now().toString(36)}`,
      session_id: session.id,
      seq: nextSeq + 1,
      role: 'assistant',
      provider_id: provider.id,
      transport_kind: provider.transport,
      model_id: model.model_id,
      reasoning_effort: model.supports_reasoning ? session.reasoning_effort : null,
      content_md: '',
      reasoning_md: null,
      reasoning_duration_ms: null,
      attachments: [],
      tool_invocations: [],
      warnings: [],
      usage: null,
      stop_reason: null,
      created_at: nowIso
    };

    session.messages.push(userMsg, assistantMsg);
    session.status = 'streaming';
    session.updated_at = nowIso;

    const startedAt = Date.now();
    let reasoningStart: number | null = null;
    const targetMsg = session.messages[session.messages.length - 1];

    const controller = transport.sendTurn(
      {
        sessionId: session.id,
        providerId: provider.id,
        transportKind: provider.transport,
        modelId: model.model_id,
        modelName: model.display_name,
        mode: session.mode,
        reasoningEffort: session.reasoning_effort,
        userText: clean,
        attachments,
        workspaceName: this.activeWorkspace?.name,
        existingProviderSessionId: warmBinding?.provider_session_id ?? null
      },
      (event) => {
        this.applyTurnEvent(session, targetMsg, provider, model, event, startedAt, () => {
          if (reasoningStart === null) reasoningStart = Date.now();
          return reasoningStart;
        });
      }
    );

    this.activeControllers.set(session.id, controller);
  }

  /**
   * Direct Phase 0 smoke test exercising Rust's `stream_mock_turn` over `cockpit://turn-event`.
   */
  runDesktopIpcSmokeTest() {
    const session = this.activeSession;
    if (!session || session.status === 'streaming') return;

    const nowIso = new Date().toISOString();
    const nextSeq = (session.messages[session.messages.length - 1]?.seq ?? 0) + 1;
    const provider = this.activeProvider;
    const model = this.activeModel;

    const assistantMsg: Message = {
      id: `msg-ipc-${Date.now().toString(36)}`,
      session_id: session.id,
      seq: nextSeq,
      role: 'assistant',
      provider_id: provider.id,
      transport_kind: this.isDesktop ? 'tauri_ipc_mock' : 'preview_mock',
      model_id: 'stream_mock_turn',
      content_md: '',
      reasoning_md: null,
      attachments: [],
      tool_invocations: [],
      warnings: [],
      usage: null,
      stop_reason: null,
      created_at: nowIso
    };

    session.messages.push(assistantMsg);
    session.status = 'streaming';
    session.updated_at = nowIso;

    const startedAt = Date.now();
    const targetMsg = session.messages[session.messages.length - 1];

    const controller = transport.streamDesktopMockTurn((event) => {
      this.applyTurnEvent(session, targetMsg, provider, model, event, startedAt, () => startedAt);
    });

    this.activeControllers.set(session.id, controller);
  }

  cancelTurn(sessionId = this.activeSessionId) {
    const controller = this.activeControllers.get(sessionId);
    if (controller) {
      controller.cancel();
      this.activeControllers.delete(sessionId);
    }
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session && session.status === 'streaming') {
      session.status = 'idle';
    }
  }

  private applyTurnEvent(
    session: Session,
    msg: Message,
    provider: ProviderProfile,
    model: ModelSpec,
    event: TurnEvent,
    startedAt: number,
    markReasoningStart: () => number
  ) {
    const nowIso = new Date().toISOString();

    switch (event.type) {
      case 'session_bound': {
        const existing = session.bindings.find(
          (b) =>
            b.invalidated_at === null &&
            b.provider_id === provider.id &&
            b.transport_kind === provider.transport &&
            b.model_id === model.model_id
        );
        if (existing) {
          existing.provider_session_id = event.provider_session_id;
          existing.last_used_at = nowIso;
          existing.last_synced_msg_seq = msg.seq;
        } else {
          session.bindings.push({
            id: `bind-${Date.now().toString(36)}`,
            session_id: session.id,
            provider_id: provider.id,
            transport_kind: provider.transport,
            model_id: model.model_id,
            provider_session_id: event.provider_session_id,
            last_synced_msg_seq: msg.seq,
            memory_sha256: this.activeWorkspace?.memory_sha256 ?? null,
            created_at: nowIso,
            last_used_at: nowIso,
            invalidated_at: null
          });
        }
        break;
      }

      case 'reasoning_delta': {
        markReasoningStart();
        msg.reasoning_md = (msg.reasoning_md ?? '') + event.text;
        break;
      }

      case 'text_delta': {
        if (msg.reasoning_md && msg.reasoning_duration_ms === null) {
          msg.reasoning_duration_ms = Math.max(250, Date.now() - markReasoningStart());
        }
        msg.content_md += event.text;
        break;
      }

      case 'tool_call_start': {
        const inv: ToolInvocation = {
          id: `inv-${event.call_id}`,
          call_id: event.call_id,
          tool_name: event.name,
          is_subagent: event.is_subagent,
          status: 'running',
          args_json: event.args_json,
          result_text: null,
          is_error: false,
          started_at: nowIso,
          ended_at: null,
          duration_ms: null,
          target_provider: typeof event.args_json.provider === 'string' ? event.args_json.provider : undefined,
          target_model: typeof event.args_json.model === 'string' ? event.args_json.model : undefined,
          target_mode:
            event.args_json.mode === 'work' || event.args_json.mode === 'readonly'
              ? event.args_json.mode
              : 'readonly',
          prompt_text: typeof event.args_json.task === 'string' ? event.args_json.task : undefined,
          files_modified: [],
          subagent_tools: [],
          source: 'broker'
        };
        msg.tool_invocations.push(inv);
        if (event.is_subagent) {
          this.selectedSubagentId = inv.id;
        }
        break;
      }

      case 'tool_call_result': {
        const inv = msg.tool_invocations.find((t) => t.call_id === event.call_id);
        if (inv) {
          inv.status = event.is_error ? 'error' : 'ok';
          inv.result_text = event.output;
          inv.is_error = event.is_error;
          inv.ended_at = nowIso;
          inv.duration_ms = event.duration_ms;
          if (inv.is_subagent && inv.target_provider && inv.target_model) {
            inv.usage = {
              input_tokens: 1240,
              output_tokens: 215,
              cache_read_tokens: 890,
              cache_write_tokens: null,
              reasoning_tokens: 310,
              latency_ms: event.duration_ms,
              usage_source: 'exact'
            };
            this.usageEvents.unshift({
              id: `u-sub-${Date.now().toString(36)}`,
              session_id: session.id,
              workspace_id: session.workspace_id,
              provider_id: inv.target_provider,
              model_id: inv.target_model,
              role_kind: 'subagent',
              mode: session.mode,
              input_tokens: 1240,
              output_tokens: 215,
              cache_read_tokens: 890,
              cache_write_tokens: null,
              reasoning_tokens: 310,
              latency_ms: event.duration_ms,
              usage_source: 'exact',
              created_at: nowIso
            });
          }
        }
        break;
      }

      case 'usage_report': {
        const latencyMs = Date.now() - startedAt;
        const source =
          provider.capabilities.usage_granularity === 'exact_tokens'
            ? 'exact'
            : provider.capabilities.usage_granularity === 'estimated_only'
              ? 'estimated'
              : 'unavailable';
        msg.usage = {
          input_tokens: event.input,
          output_tokens: event.output,
          cache_read_tokens: event.cache_read,
          cache_write_tokens: event.cache_write,
          reasoning_tokens: event.reasoning,
          latency_ms: latencyMs,
          usage_source: source
        };
        this.usageEvents.unshift({
          id: `u-${Date.now().toString(36)}`,
          session_id: session.id,
          workspace_id: session.workspace_id,
          provider_id: provider.id,
          model_id: model.model_id,
          role_kind: 'driver',
          mode: session.mode,
          input_tokens: event.input,
          output_tokens: event.output,
          cache_read_tokens: event.cache_read,
          cache_write_tokens: event.cache_write,
          reasoning_tokens: event.reasoning,
          latency_ms: latencyMs,
          usage_source: source,
          created_at: nowIso
        });
        break;
      }

      case 'warning': {
        msg.warnings.push({ code: event.code, message: event.message });
        break;
      }

      case 'turn_complete': {
        msg.stop_reason = event.stop_reason;
        session.status = 'idle';
        session.updated_at = nowIso;
        const binding = session.bindings.find(
          (b) =>
            b.invalidated_at === null &&
            b.provider_id === provider.id &&
            b.transport_kind === provider.transport &&
            b.model_id === model.model_id
        );
        if (binding) {
          binding.last_synced_msg_seq = msg.seq;
          binding.last_used_at = nowIso;
        }
        this.activeControllers.delete(session.id);
        break;
      }

      case 'turn_error': {
        msg.warnings.push({ code: event.code, message: event.message });
        msg.stop_reason = 'error';
        session.status = 'error';
        session.updated_at = nowIso;
        this.activeControllers.delete(session.id);
        this.pushToast(event.message, 'error');
        break;
      }
    }
  }

  // Right Drawer actions
  inspectSubagent(invocationId: string) {
    this.selectedSubagentId = invocationId;
    this.rightDrawerTab = 'subagents';
    this.rightDrawerOpen = true;
  }

  toggleRightDrawer(tab?: RightDrawerTab) {
    if (tab) {
      if (this.rightDrawerOpen && this.rightDrawerTab === tab) {
        this.rightDrawerOpen = false;
      } else {
        this.rightDrawerTab = tab;
        this.rightDrawerOpen = true;
      }
    } else {
      this.rightDrawerOpen = !this.rightDrawerOpen;
    }
  }

  saveWorkspaceMemory(workspaceId: string, projectMd: string, memoryMd: string) {
    const ws = this.getWorkspace(workspaceId);
    if (!ws) return;
    ws.project_md = projectMd;
    ws.memory_md = memoryMd;
    ws.memory_sha256 = quickHashHex(`${projectMd}\n---\n${memoryMd}`);
    this.pushToast('Saved workspace memory (Tier 2 delta will sync next turn).', 'success');
  }

  compactWorkspaceMemory(workspaceId: string) {
    const ws = this.getWorkspace(workspaceId);
    if (!ws) return;
    const lines = ws.memory_md.split('\n').filter((l) => l.trim().length > 0);
    const compacted = `## [${new Date().toISOString().slice(0, 10)}][compacted]\n- Summarized ${lines.length} prior entries into concise working log.\n${lines.slice(-4).join('\n')}`;
    ws.memory_md = compacted;
    ws.memory_sha256 = quickHashHex(`${ws.project_md}\n---\n${ws.memory_md}`);
    this.pushToast('Memory compacted cleanly.', 'success');
  }

  invalidateBinding(bindingId: string) {
    const session = this.activeSession;
    if (!session) return;
    const binding = session.bindings.find((b) => b.id === bindingId);
    if (!binding) return;
    binding.invalidated_at = new Date().toISOString();
    this.pushToast(
      `Reset ${binding.provider_id} binding — next turn will re-seed clean Tier 1 context.`,
      'info'
    );
  }

  addWorkspace(name: string, rootPath: string) {
    const cleanName = name.trim();
    const cleanPath = rootPath.trim();
    if (!cleanName || !cleanPath) return;
    const nowIso = new Date().toISOString();
    const ws: Workspace = {
      id: `ws-${Date.now().toString(36)}`,
      name: cleanName,
      root_path: cleanPath,
      branch: 'main',
      default_provider: 'gemini',
      default_model: 'gemini-4-neon-high',
      project_md: `# ${cleanName}\n\n- Workspace root: \`${cleanPath}\`\n- Add stable architecture invariants and build/test commands here.`,
      memory_md: `## [${nowIso.slice(0, 10)}][cockpit]\n- Workspace registered in Cockpit.`,
      memory_sha256: quickHashHex(cleanPath),
      git_changes: [],
      sample_files: ['README.md'],
      created_at: nowIso,
      last_opened_at: nowIso
    };
    this.workspaces = [ws, ...this.workspaces];
    this.expandedProjects = { ...this.expandedProjects, [ws.id]: true };
    this.createSession('work', ws.id);
    this.pushToast(`Added ${cleanName}.`, 'success');
  }

  // Providers & Health actions
  async checkProviderHealth(providerId: string) {
    const provider = this.getProvider(providerId);
    if (!provider) return;
    this.checkingProviderId = providerId;
    try {
      const result = await transport.checkProviderHealth(provider);
      provider.health = result;
      this.pushToast(
        `${provider.name}: ${result.reachable ? 'Healthy' : 'Offline / Check config'}`,
        result.reachable ? 'success' : 'warning'
      );
    } finally {
      this.checkingProviderId = null;
    }
  }

  async checkAllProvidersHealth() {
    for (const p of this.providers) {
      await this.checkProviderHealth(p.id);
    }
  }

  updateProviderConfig(
    providerId: string,
    patch: Partial<Pick<ProviderProfile, 'transport' | 'binary' | 'base_url' | 'api_key_env' | 'default_effort'>>
  ) {
    const provider = this.getProvider(providerId);
    if (!provider) return;
    Object.assign(provider, patch);
    this.pushToast(`Updated ${provider.name} configuration.`, 'success');
  }
}

export const cockpit = new CockpitStore();
