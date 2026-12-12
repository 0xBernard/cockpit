import {
  INITIAL_PROVIDERS,
  INITIAL_QUOTAS,
  INITIAL_SESSIONS,
  INITIAL_USAGE_EVENTS,
  INITIAL_WORKFLOWS,
  INITIAL_WORKSPACES
} from '$lib/data/seed';
import {
  GateConflictError,
  transport,
  type BootstrapPayload,
  type ConsultRequest,
  type TurnEventEnvelope,
  type DaemonConnectionStatus,
  type RustMessageRecord,
  type RustSessionRecord,
  type RustWorkflowEvent,
  type StreamController
} from '$lib/transport/client';
import type {
  ActiveView,
  ApprovalPolicy,
  AttachmentItem,
  GateDecisionPayload,
  Message,
  Mode,
  ModelSpec,
  ProviderProfile,
  ProviderQuota,
  ReasoningEffort,
  RightDrawerTab,
  Session,
  SessionBinding,
  SkillSummary,
  ThemePreference,
  ToastNotice,
  ToolInvocation,
  TurnEvent,
  UsageEvent,
  WorkflowRun,
  WorkflowStepRun,
  WorkflowSummary,
  Workspace
} from '$lib/types/cockpit';
import { computeCacheHitRate, quickHashHex } from '$lib/utils/format';

const STORAGE_THEME_KEY = 'cockpit.theme.v1';

function mapRustMessage(m: RustMessageRecord): Message {
  let attachments: AttachmentItem[] = [];
  try {
    const parsed = JSON.parse(m.attachments_json);
    if (Array.isArray(parsed)) {
      attachments = parsed.map((a: Record<string, unknown>, idx: number) => ({
        id: `att-${m.id}-${idx}`,
        name: String(a.display_name ?? a.name ?? a.path ?? 'file'),
        path: String(a.path ?? ''),
        kind:
          typeof a.media_type === 'string' && a.media_type.startsWith('image/')
            ? 'image'
            : 'workspace_file',
        media_type: typeof a.media_type === 'string' ? a.media_type : undefined
      }));
    }
  } catch {
    attachments = [];
  }

  return {
    id: m.id,
    session_id: m.session_id,
    seq: m.seq,
    role: m.role,
    provider_id: m.provider_id,
    model_id: m.model_id,
    content_md: m.content_md,
    reasoning_md: m.reasoning_md,
    attachments,
    tool_invocations: m.tool_invocations.map((t) => ({
      id: t.id,
      call_id: t.call_id,
      tool_name: t.tool_name,
      is_subagent: t.is_subagent,
      status: t.ended_at ? (t.is_error ? 'error' : 'ok') : 'running',
      args_json: t.args_json,
      result_text: t.result_text,
      is_error: t.is_error,
      started_at: t.started_at,
      ended_at: t.ended_at,
      duration_ms: t.duration_ms,
      prompt_text: typeof t.args_json?.task === 'string' ? t.args_json.task : undefined,
      target_mode: t.args_json?.mode === 'work' ? 'work' : 'readonly',
      target_provider: t.target_provider ?? (typeof t.args_json?.provider === 'string' ? t.args_json.provider : undefined),
      target_model: t.target_model ?? (typeof t.args_json?.model === 'string' ? t.args_json.model : undefined),
      target_provider_session_id: t.target_provider_session_id ?? undefined
    })),
    warnings: [],
    usage: m.usage
      ? {
          input_tokens: m.usage.input_tokens,
          output_tokens: m.usage.output_tokens,
          cache_read_tokens: m.usage.cache_read_tokens,
          cache_write_tokens: m.usage.cache_write_tokens,
          reasoning_tokens: m.usage.reasoning_tokens,
          latency_ms: m.usage.latency_ms,
          usage_source: m.usage.usage_source
        }
      : null,
    stop_reason: m.stop_reason,
    created_at: m.created_at
  };
}

function mapRustSession(s: RustSessionRecord): Session {
  return {
    id: s.id,
    workspace_id: s.workspace_id,
    mode: s.mode,
    approval_policy: 'manual',
    title: s.title,
    active_provider: s.active_provider ?? 'codex',
    active_model: s.active_model ?? 'gpt-5.3-codex',
    reasoning_effort: 'high',
    status: s.status,
    created_at: s.created_at,
    updated_at: s.updated_at,
    messages: s.messages.map(mapRustMessage),
    bindings: s.bindings
  };
}

class CockpitStore {
  providers = $state<ProviderProfile[]>(structuredClone(INITIAL_PROVIDERS));
  workspaces = $state<Workspace[]>(structuredClone(INITIAL_WORKSPACES));
  sessions = $state<Session[]>(structuredClone(INITIAL_SESSIONS));
  usageEvents = $state<UsageEvent[]>(structuredClone(INITIAL_USAGE_EVENTS));
  quotas = $state<ProviderQuota[]>(structuredClone(INITIAL_QUOTAS));
  workflows = $state<WorkflowSummary[]>(structuredClone(INITIAL_WORKFLOWS));
  workflowRuns = $state<WorkflowRun[]>([]);
  skillDirs = $state<string[]>([]);
  skills = $state<SkillSummary[]>([]);

  activeView = $state<ActiveView>('chat');
  activeSessionId = $state<string>(INITIAL_SESSIONS[0].id);
  workspaceFilter = $state<string>('all');
  sidebarSearch = $state('');
  sidebarCollapsed = $state(false);
  projectsSectionOpen = $state(true);
  chatsSectionOpen = $state(true);
  limitsSectionOpen = $state(true);
  expandedProjects = $state<Record<string, boolean>>({ 'ws-cockpit': true });
  rightDrawerOpen = $state(false);
  rightDrawerTab = $state<RightDrawerTab>('subagents');
  selectedSubagentId = $state<string | null>(null);

  modelPickerOpen = $state(false);
  workflowPickerOpen = $state(false);
  preselectedWorkflowId = $state<string>('feature-delivery');
  submittingGateRunId = $state<string | null>(null);
  settingsOpen = $state(false);
  commandPaletteOpen = $state(false);

  theme = $state<ThemePreference>('dark');
  defaultApprovalPolicy = $state<ApprovalPolicy>('manual');

  isDesktop = $state(transport.isDesktop);
  daemonStatus = $state<DaemonConnectionStatus>(transport.isDesktop ? 'disconnected' : 'connected');
  daemonMode = $state<string | null>(null);
  bootstrapped = $state(false);
  setupOpen = $state(false);
  boardRequest = $state('');
  boardRevision = $state(0);
  private pendingTurns = new Map<string, TurnEventEnvelope[]>();
  liveProviderIds = $state<string[]>([]);
  checkingProviderId = $state<string | null>(null);
  checkingQuotas = $state(false);
  toasts = $state<ToastNotice[]>([]);

  private activeControllers = new Map<string, StreamController>();
  private turnStartTimes = new Map<string, number>();
  private isolatedTurnMessageIds = new Set<string>();
  private unlistenTurns: (() => void) | null = null;
  private unlistenWorkflows: (() => void) | null = null;
  private unlistenResync: (() => void) | null = null;
  private unlistenStatus: (() => void) | null = null;
  private resyncInFlight = false;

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
    return p.models.find((m) => m.model_id === s?.active_model) ?? p.models[0] ?? {
      provider_id: p.id, model_id: s?.active_model ?? '', display_name: s?.active_model || 'Select a model',
      context_window: null, supports_attachments: false, supports_reasoning: false
    };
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

  // Initialization & desktop bootstrap
  initTheme() {
    if (typeof window === 'undefined') return;
    const saved = window.localStorage.getItem(STORAGE_THEME_KEY) as ThemePreference | null;
    if (saved === 'dark' || saved === 'light' || saved === 'system') {
      this.theme = saved;
    }
    this.applyTheme();
  }

  private async hydrateFromBootstrap(data: BootstrapPayload, preserveSelection: boolean) {
    // Hydrate providers (merge live health, capabilities, models, binary/config, and register custom providers)
    const nowIso = new Date().toISOString();
    this.liveProviderIds = data.providers.map(p => p.id);
    for (const bp of data.providers) {
      const hydratedModels = bp.models.map((m) => ({
        provider_id: m.provider_id,
        model_id: m.model_id,
        display_name: m.display_name,
        context_window: m.context_window,
        supports_reasoning: Boolean(m.supports_reasoning),
        supports_attachments: bp.capabilities?.supports_attachments ?? false
      }));
      const existing = this.providers.find((p) => p.id === bp.id);
      if (existing) {
        existing.enabled = bp.enabled;
        existing.transport = bp.transport;
        if (bp.binary !== null) existing.binary = bp.binary;
        if (bp.base_url !== null) existing.base_url = bp.base_url;
        if (bp.api_key_env !== null) existing.api_key_env = bp.api_key_env;
        if (bp.default_effort) {
          existing.default_effort = bp.default_effort as ReasoningEffort;
        }
        if (bp.capabilities) {
          existing.capabilities = bp.capabilities;
        }
        existing.health = { ...bp.health, checked_at: nowIso };
        if (hydratedModels.length > 0 || bp.transport === 'chatgpt_plan') {
          existing.models = hydratedModels;
        }
      } else {
        const displayName = bp.id
          .split(/[-_]+/)
          .filter(Boolean)
          .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
          .join(' ');
        this.providers.push({
          id: bp.id,
          name: bp.transport === 'chatgpt_plan' ? 'ChatGPT' : displayName || bp.id,
          enabled: bp.enabled,
          accent: 'ollama',
          transport: bp.transport,
          binary: bp.binary ?? undefined,
          base_url: bp.base_url ?? undefined,
          api_key_env: bp.api_key_env ?? undefined,
          default_effort: (bp.default_effort as ReasoningEffort | null) ?? undefined,
          capabilities: bp.capabilities ?? {
            supports_resume: false,
            supports_streaming: true,
            supports_native_tools: false,
            supports_mcp_injection: false,
            supports_attachments: false,
            supports_tool_disable: true,
            supports_readonly_sandbox: false,
            usage_granularity: 'exact_tokens'
          },
          health: { ...bp.health, checked_at: nowIso },
          models: hydratedModels
        });
      }
    }

    // Always hydrate workspaces from SQLite in desktop mode (never retain fake seed workspaces).
    this.workspaces = data.workspaces.map((w) => ({
      id: w.id,
      name: w.name,
      root_path: w.root_path,
      branch: '',
      default_provider: w.default_provider ?? 'codex',
      default_model: w.default_model ?? 'gpt-6.2-astra',
      project_md: '',
      memory_md: '',
      memory_sha256: '00000000',
      git_changes: [],
      sample_files: [],
      created_at: w.created_at,
      last_opened_at: w.last_opened_at ?? w.created_at
    }));
    const expanded: Record<string, boolean> = {};
    for (const w of this.workspaces) expanded[w.id] = this.expandedProjects[w.id] ?? true;
    this.expandedProjects = expanded;

    // Hydrate usage ledger & quotas
    this.usageEvents = data.usage_events.map((u) => ({
      id: u.id,
      session_id: u.session_id,
      workspace_id: u.workspace_id,
      provider_id: u.provider_id,
      model_id: u.model_id,
      role_kind: u.role_kind,
      mode: u.mode,
      input_tokens: u.input_tokens,
      output_tokens: u.output_tokens,
      cache_read_tokens: u.cache_read_tokens,
      cache_write_tokens: u.cache_write_tokens,
      reasoning_tokens: u.reasoning_tokens,
      latency_ms: u.latency_ms,
      usage_source: u.usage_source,
      created_at: u.created_at
    }));
    if (data.quotas.length > 0) {
      this.quotas = data.quotas;
    }
    if (data.workflows) {
      this.workflows = data.workflows;
    }
    if (data.workflow_runs) {
      this.workflowRuns = data.workflow_runs;
    }
    if (data.skill_dirs) {
      this.skillDirs = data.skill_dirs;
    }
    if (data.skills) {
      this.skills = data.skills;
    }

    // Hydrate persisted SQLite sessions (or create one fresh persisted chat)
    const fallbackProv =
      this.providers.find((p) => p.enabled && p.health.reachable) ??
      this.providers.find((p) => p.enabled) ??
      this.providers[0];
    if (data.sessions.length > 0) {
      this.sessions = data.sessions.map(mapRustSession);
      if (!preserveSelection && this.daemonMode === 'remote') {
        const last = localStorage.getItem('cockpit.session:' + this.daemonHost);
        this.activeSessionId = this.sessions.find(s => s.id === last)?.id
          ?? this.sessions.find(s => s.status === 'streaming')?.id ?? this.sessions[0].id;
        preserveSelection = true;
      }
      if (!preserveSelection || !this.sessions.some((s) => s.id === this.activeSessionId)) {
        this.activeSessionId = this.sessions[0].id;
      }
    } else {
      const created = await transport.createSession({
        workspace_id: null,
        mode: 'chat',
        title: 'New chat',
        active_provider: fallbackProv.id,
        active_model: fallbackProv.models[0]?.model_id ?? 'gpt-5.3-codex'
      });
      if (created) {
        const mapped = mapRustSession(created);
        this.sessions = [mapped];
        this.activeSessionId = mapped.id;
      }
    }
  }

  daemonHost = $state('');
  syncProblem = $state('');
  private retrySync: ReturnType<typeof setTimeout> | undefined;
  private syncAgain = false;
  private reattached = new Set<string>();
  private disposed = false;

  private scheduleSync(delay = 250) {
    if (this.disposed || this.retrySync !== undefined) return;
    this.retrySync = setTimeout(() => {
      this.retrySync = undefined;
      void this.resyncFromDaemon();
    }, delay);
  }

  async resyncFromDaemon() {
    if (!this.isDesktop || this.disposed) return;
    if (this.resyncInFlight) {
      this.syncAgain = true;
      return;
    }
    if (this.pendingTurns.size) {
      this.scheduleSync();
      return;
    }
    clearTimeout(this.retrySync);
    this.retrySync = undefined;
    this.resyncInFlight = true;
    try {
      const conn = await transport.getConnection();
      if (!conn) throw new Error('No daemon connection');
      this.daemonMode = conn.mode;
      this.daemonHost = conn.label || new URL(conn.base_url).host;
      const data = await transport.bootstrap();
      if (this.disposed || !data) return;
      if (this.pendingTurns.size) {
        this.syncAgain = true;
        return;
      }
      await this.hydrateFromBootstrap(data, this.bootstrapped);
      // Streaming text is finalized in SQLite at turn completion. Replace
      // partial deltas with the authoritative transcript after reattachment.
      this.reattached = new Set(data.sessions.filter(s => s.status === 'streaming').map(s => s.id));
      this.syncProblem = '';
      this.bootstrapped = true;
    } catch (error) {
      this.syncProblem = String(error);
      this.scheduleSync(5000);
    } finally {
      this.resyncInFlight = false;
      if (this.syncAgain) {
        this.syncAgain = false;
        this.scheduleSync();
      }
    }
  }

  async initDesktop(): Promise<() => void> {
    if (!this.isDesktop) {
      await this.refreshQuotas();
      this.bootstrapped = true;
      return () => {};
    }

    this.disposed = false;
    let hiddenAt = Date.now();
    const resume = (event: Event) => {
      if (document.visibilityState !== 'visible') {
        hiddenAt = Date.now();
      } else if (event.type === 'online' || Date.now() - hiddenAt > 15000 || this.daemonStatus !== 'connected') {
        // Resync once the new stream is listening, closing the snapshot/event gap.
        transport.reconnect();
      }
    };
    window.addEventListener('online', resume);
    document.addEventListener('visibilitychange', resume);
    this.unlistenStatus = transport.subscribeConnectionStatus((status) => {
      this.daemonStatus = status;
      if (status === 'connected' && this.bootstrapped && this.syncProblem) this.scheduleSync();
    });

    this.unlistenResync = transport.subscribeResync(() => {
      void this.resyncFromDaemon();
    });

    this.unlistenWorkflows = await transport.subscribeWorkflowEvents((ev) => {
      this.applyWorkflowEvent(ev);
    });

    this.unlistenTurns = await transport.subscribeTurnEvents((env) => {
      const terminal = env.event.type === 'turn_complete' || env.event.type === 'turn_error';
      if (terminal && (this.reattached.delete(env.session_id) || this.resyncInFlight)) {
        this.scheduleSync();
      }
      const session = this.sessions.find((s) => s.id === env.session_id);
      if (!session) {
        if (terminal) this.scheduleSync();
        return;
      }
      const msg = session.messages.find((m) => m.id === env.message_id);
      if (!msg) {
        // The daemon can emit the first tool events before the HTTP acknowledgement.
        const pending = this.pendingTurns.get(session.id);
        if (pending) pending.push(env);
        else if (terminal) this.scheduleSync();
        return;
      }
      const provider = this.getProvider(msg.provider_id) ?? this.activeProvider;
      const model = this.getModel(msg.provider_id, msg.model_id) ?? this.activeModel;
      const startedAt = this.turnStartTimes.get(env.message_id) ?? Date.now();
      this.applyTurnEvent(session, msg, provider, model, env.event, startedAt);
    });

    await this.resyncFromDaemon();

    return () => {
      this.disposed = true;
      clearTimeout(this.retrySync);
      this.retrySync = undefined;
      window.removeEventListener('online', resume);
      document.removeEventListener('visibilitychange', resume);
      this.unlistenTurns?.();
      this.unlistenTurns = null;
      this.unlistenWorkflows?.();
      this.unlistenWorkflows = null;
      this.unlistenResync?.();
      this.unlistenResync = null;
      this.unlistenStatus?.();
      this.unlistenStatus = null;
    };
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

  async refreshQuotas() {
    if (this.checkingQuotas) return;
    this.checkingQuotas = true;
    try {
      this.quotas = await transport.checkProviderQuotas();
    } finally {
      this.checkingQuotas = false;
    }
  }

  selectSession(sessionId: string) {
    this.activeSessionId = sessionId;
    if (this.daemonMode === 'remote') localStorage.setItem('cockpit.session:' + this.daemonHost, sessionId);
    this.activeView = 'chat';
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session?.mode === 'chat') {
      this.rightDrawerOpen = false;
    }
    const subs = this.activeSessionSubagents;
    this.selectedSubagentId = subs.length > 0 ? subs[subs.length - 1].id : null;
  }

  async createSession(mode: Mode, workspaceId?: string | null) {
    const ws =
      mode === 'work'
        ? this.getWorkspace(workspaceId ?? this.workspaces[0]?.id ?? null)
        : undefined;

    const preferredProv =
      (ws?.default_provider && this.getProvider(ws.default_provider)?.enabled
        ? this.getProvider(ws.default_provider)
        : undefined) ??
      this.providers.find((p) => p.enabled && p.health.reachable) ??
      this.providers.find((p) => p.enabled) ??
      this.providers[0];
    const providerId = preferredProv.id;
    const cliDefaultModel = preferredProv.models.find((m) =>
      m.display_name.includes('(CLI default)')
    )?.model_id;
    const wsModel =
      ws?.default_provider === providerId &&
      !(cliDefaultModel && ws.default_model === 'gpt-5.3-codex')
        ? ws.default_model
        : undefined;
    const modelId =
      wsModel ?? preferredProv.models[0]?.model_id ?? 'default';
    const title = mode === 'work' ? `New ${ws?.name ?? 'work'} session` : 'New chat';

    let newSession: Session;
    if (this.isDesktop) {
      const created = await transport.createSession({
        workspace_id: ws?.id ?? null,
        mode,
        title,
        active_provider: providerId,
        active_model: modelId
      });
      if (created) {
        newSession = mapRustSession(created);
        newSession.approval_policy = this.defaultApprovalPolicy;
        newSession.reasoning_effort = preferredProv.default_effort ?? 'high';
      } else {
        return;
      }
    } else {
      const nowIso = new Date().toISOString();
      newSession = {
        id: `sess-${Date.now().toString(36)}`,
        workspace_id: ws?.id ?? null,
        mode,
        approval_policy: this.defaultApprovalPolicy,
        title,
        active_provider: providerId,
        active_model: modelId,
        reasoning_effort: preferredProv.default_effort ?? 'high',
        status: 'idle',
        created_at: nowIso,
        updated_at: nowIso,
        messages: [],
        bindings: []
      };
    }

    this.sessions = [newSession, ...this.sessions];
    this.activeSessionId = newSession.id;
    if (this.daemonMode === 'remote') localStorage.setItem('cockpit.session:' + this.daemonHost, newSession.id);
    this.activeView = 'chat';
    if (ws) {
      this.expandedProjects = { ...this.expandedProjects, [ws.id]: true };
    }
    this.selectedSubagentId = null;
  }

  renameSession(sessionId: string, title: string) {
    const clean = title.trim();
    if (!clean) return;
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session) {
      session.title = clean;
      session.updated_at = new Date().toISOString();
      void transport.renameSession(sessionId, clean);
    }
  }

  deleteSession(sessionId: string) {
    this.cancelTurn(sessionId);
    this.workflowRuns = this.workflowRuns.filter((r) => r.session_id !== sessionId);
    void transport.deleteSession(sessionId);
    const remaining = this.sessions.filter((s) => s.id !== sessionId);
    if (remaining.length === 0) {
      this.sessions = [];
      void this.createSession('chat');
      return;
    }
    this.sessions = remaining;
    if (this.activeSessionId === sessionId) {
      this.activeSessionId = remaining[0].id;
    }
  }

  async switchMode(targetMode: Mode, workspaceId?: string) {
    const session = this.activeSession;
    if (!session || session.mode === targetMode) return;

    if (targetMode === 'chat') {
      void this.createSession('chat');
      return;
    }

    const ws = this.getWorkspace(workspaceId ?? this.workspaces[0]?.id ?? null);
    if (!ws) {
      this.pushToast('Add a project folder using "+" under Projects first.', 'warning');
      return;
    }
    try {
      await transport.updateSessionMode(session.id, 'work', ws.id);
      session.mode = 'work';
      session.workspace_id = ws.id;
      session.updated_at = new Date().toISOString();
    } catch (error: unknown) {
      this.pushToast(`Failed to attach workspace: ${String(error)}`, 'error');
    }
  }

  setApprovalPolicy(policy: ApprovalPolicy) {
    const session = this.activeSession;
    if (!session) return;
    session.approval_policy = policy;
  }

  selectModel(providerId: string, modelId: string, effort?: ReasoningEffort) {
    const session = this.activeSession;
    if (!session) return;

    const prevProvider = session.active_provider;
    const prevModel = session.active_model;
    const targetProvider = this.getProvider(providerId);
    if (!targetProvider) return;
    if (!targetProvider.enabled) {
      this.pushToast(`${targetProvider.name} is disabled.`, 'warning');
      return;
    }

    session.active_provider = providerId;
    session.active_model = modelId;
    if (effort) {
      session.reasoning_effort = effort;
    } else if (targetProvider.default_effort) {
      session.reasoning_effort = targetProvider.default_effort;
    }
    void transport.updateSessionModel(session.id, providerId, modelId);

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

      session.messages.push({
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
      });
    }

    this.modelPickerOpen = false;
  }

  setReasoningEffort(effort: ReasoningEffort) {
    const session = this.activeSession;
    if (!session) return;
    session.reasoning_effort = effort;
  }

  async consult(request: ConsultRequest, signal: AbortSignal) {
    const { session, failure, message_id, decision, actual } = await transport.consult(request, signal);
    const reply = session.messages.find((m) => m.id === message_id);
    this.sessions = [mapRustSession(session), ...this.sessions.filter((s) => s.id !== session.id)];
    const usage = reply?.usage;
    if (usage && !this.usageEvents.some((u) => u.id === usage.id)) {
      this.usageEvents.unshift(usage);
    }
    if (failure || !reply) throw new Error(failure || 'No answer returned');
    return { text: reply.content_md, decision, actual, sessionId: session.id };
  }

  async sendUserMessage(text: string, attachments: AttachmentItem[] = []) {
    const session = this.activeSession;
    if (!session || session.status === 'streaming') return;
    if (this.getSessionBlockingWorkflowRun(session.id)) {
      this.pushToast(
        'Session has an active workflow or pending decision gate. Resolve or abort it first.',
        'warning'
      );
      return;
    }
    const clean = text.trim();
    if (!clean && attachments.length === 0) return;

    const provider = this.activeProvider;
    const model = this.activeModel;

    if (!model || provider.id !== session.active_provider || model.model_id !== session.active_model) {
      this.pushToast('The selected model is unavailable. Choose a model before sending.', 'warning');
      return;
    }
    if (!provider.enabled) {
      this.pushToast(`${provider.name} is disabled.`, 'warning');
      return;
    }

    if (!this.isDesktop) {
      this.pushToast('Run the Cockpit desktop app to invoke live CLIs.', 'warning');
      return;
    }

    if (this.daemonStatus !== 'connected' || this.syncProblem || this.resyncInFlight) {
      this.pushToast('Waiting for the daemon to sync. Your draft is saved here.', 'warning');
      return false;
    }
    session.status = 'streaming';
    const early: TurnEventEnvelope[] = [];
    this.pendingTurns.set(session.id, early);
    const started = Date.now();
    try {
      const ack = await transport.sendDesktopTurn({
        sessionId: session.id,
        providerId: provider.id,
        modelId: model.model_id,
        mode: session.mode,
        reasoningEffort: session.reasoning_effort,
        userText: clean,
        attachments
      });

      session.title = ack.session_title;
      const userMsg = mapRustMessage(ack.user_message);
      const assistantMsg = mapRustMessage(ack.assistant_message);
      assistantMsg.transport_kind = provider.transport;
      assistantMsg.reasoning_effort = model.supports_reasoning ? session.reasoning_effort : null;

      this.turnStartTimes.set(assistantMsg.id, started);
      session.messages.push(userMsg, assistantMsg);
      session.updated_at = userMsg.created_at;
      for (const env of early) {
        if (env.message_id === assistantMsg.id) {
          this.applyTurnEvent(session, assistantMsg, provider, model, env.event, started);
        }
      }
      return true;
    } catch (error: unknown) {
      session.status = 'error';
      this.syncProblem = 'Checking whether the server accepted the turn.';
      this.pushToast(String(error), 'error');
      this.scheduleSync();
      return false;
    } finally {
      this.pendingTurns.delete(session.id);
    }
  }

  cancelTurn(sessionId = this.activeSessionId) {
    const controller = this.activeControllers.get(sessionId);
    if (controller) {
      controller.cancel();
      this.activeControllers.delete(sessionId);
    }
    if (this.isDesktop) {
      void transport.cancelDesktopTurn(sessionId);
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
    startedAt: number
  ) {
    const nowIso = new Date().toISOString();

    switch (event.type) {
      case 'session_bound': {
        if (this.isolatedTurnMessageIds.has(msg.id)) {
          break;
        }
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
        msg.reasoning_md = (msg.reasoning_md ?? '') + event.text;
        break;
      }

      case 'text_delta': {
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
        for (const inv of msg.tool_invocations) if (inv.status === 'running') inv.status = 'error';
        msg.stop_reason = event.stop_reason;
        session.status = 'idle';
        session.updated_at = nowIso;
        this.turnStartTimes.delete(msg.id);
        const isIsolated = this.isolatedTurnMessageIds.delete(msg.id);
        if (!isIsolated) {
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
        }
        this.activeControllers.delete(session.id);
        break;
      }

      case 'turn_error': {
        for (const inv of msg.tool_invocations) if (inv.status === 'running') inv.status = 'error';
        msg.warnings.push({ code: event.code, message: event.message });
        msg.stop_reason = 'error';
        session.status = 'error';
        session.updated_at = nowIso;
        this.turnStartTimes.delete(msg.id);
        this.isolatedTurnMessageIds.delete(msg.id);
        this.activeControllers.delete(session.id);
        this.pushToast(event.message, 'error');
        break;
      }
    }
  }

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

  wikiDraft = $state<{ session: string; title: string; body: string } | null>(null);

  invalidateBinding(bindingId: string) {
    const session = this.activeSession;
    if (!session) return;
    const binding = session.bindings.find((b) => b.id === bindingId);
    if (!binding) return;
    binding.invalidated_at = new Date().toISOString();
    void transport.invalidateBinding(bindingId);
  }

  async addWorkspace(name: string, rootPath: string) {
    const cleanName = name.trim();
    const cleanPath = rootPath.trim();
    if (!cleanName || !cleanPath) return;
    const nowIso = new Date().toISOString();

    const preferredProv =
      this.providers.find((p) => p.enabled && p.health.reachable) ??
      this.providers.find((p) => p.enabled) ??
      this.providers[0];
    const defaultProviderId = preferredProv?.id ?? 'codex';
    const defaultModelId = preferredProv?.models[0]?.model_id ?? 'default';

    let id = `ws-${Date.now().toString(36)}`;
    if (this.isDesktop) {
      const saved = await transport.upsertWorkspace({
        name: cleanName,
        root_path: cleanPath,
        default_provider: defaultProviderId,
        default_model: defaultModelId
      });
      if (saved) id = saved.id;
    }

    const ws: Workspace = {
      id,
      name: cleanName,
      root_path: cleanPath,
      branch: 'main',
      default_provider: defaultProviderId,
      default_model: defaultModelId,
      project_md: '',
      memory_md: '',
      memory_sha256: quickHashHex(cleanPath),
      git_changes: [],
      sample_files: [],
      created_at: nowIso,
      last_opened_at: nowIso
    };
    this.workspaces = [ws, ...this.workspaces.filter((w) => w.id !== ws.id)];
    this.expandedProjects = { ...this.expandedProjects, [ws.id]: true };
    await this.createSession('work', ws.id);
  }

  async checkProviderHealth(providerId: string) {
    const provider = this.getProvider(providerId);
    if (!provider || !provider.enabled) return;
    this.checkingProviderId = providerId;
    try {
      const result = await transport.checkProviderHealth(provider);
      provider.health = result;
      if (provider.transport === 'chatgpt_plan') provider.models = [];
      if (result.reachable) {
        const models = await transport.refreshProviderModels(providerId);
        if (models && models.length > 0) {
          provider.models = models;
        }
      }
      this.pushToast(
        `${provider.name}: ${result.reachable ? result.version ?? 'Online' : result.message ?? 'Offline'}`,
        result.reachable ? 'success' : 'warning'
      );
    } finally {
      this.checkingProviderId = null;
    }
  }

  async checkAllProvidersHealth() {
    for (const p of this.providers) {
      if (!p.enabled) continue;
      await this.checkProviderHealth(p.id);
    }
  }

  async updateProviderConfig(
    providerId: string,
    patch: Partial<Pick<ProviderProfile, 'transport' | 'binary' | 'base_url' | 'api_key_env' | 'default_effort'>>
  ) {
    const provider = this.getProvider(providerId);
    if (!provider) return;
    Object.assign(provider, patch);
    await transport.updateProviderConfig(providerId, patch);
    if (this.isDesktop) {
      await this.checkProviderHealth(providerId);
    }
  }

  // --- Supervised Skill Chains (Workflows) ---

  getSessionBlockingWorkflowRun(sessionId: string): WorkflowRun | null {
    return (
      this.workflowRuns.find(
        (r) =>
          r.session_id === sessionId &&
          (r.status === 'running' || r.status === 'awaiting_decision' || r.status === 'unknown')
      ) ?? null
    );
  }

  getSessionLatestWorkflowRun(sessionId: string): WorkflowRun | null {
    const blocking = this.getSessionBlockingWorkflowRun(sessionId);
    if (blocking) return blocking;
    const runs = this.workflowRuns
      .filter((r) => r.session_id === sessionId)
      .sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime());
    return runs[0] ?? null;
  }

  get activeWorkflowRun(): WorkflowRun | null {
    const s = this.activeSession;
    if (!s) return null;
    return this.getSessionLatestWorkflowRun(s.id);
  }

  get activeAwaitingGate(): WorkflowStepRun | null {
    const run = this.activeWorkflowRun;
    if (!run || run.status !== 'awaiting_decision') return null;
    for (let i = run.steps.length - 1; i >= 0; i--) {
      const step = run.steps[i];
      if (step.step_kind === 'gate' && step.status === 'awaiting_decision') {
        return step;
      }
    }
    return null;
  }

  private upsertWorkflowRun(run: WorkflowRun) {
    const idx = this.workflowRuns.findIndex((r) => r.id === run.id);
    if (idx >= 0) {
      this.workflowRuns[idx] = run;
    } else {
      this.workflowRuns = [run, ...this.workflowRuns];
    }
  }

  private isStepIsolatedFromDriverBinding(run: WorkflowRun, stepId: string): boolean {
    try {
      const parsed = JSON.parse(run.definition_json) as {
        steps?: Array<{ id?: string; sandbox?: string; fresh_context?: boolean }>;
      };
      const defStep = parsed.steps?.find((s) => s.id === stepId);
      if (!defStep) return false;
      return defStep.sandbox === 'read_only' || Boolean(defStep.fresh_context);
    } catch {
      return false;
    }
  }

  private applyWorkflowEvent(ev: RustWorkflowEvent) {
    switch (ev.type) {
      case 'step_turn_started': {
        this.upsertWorkflowRun(ev.run);
        const session = this.sessions.find((s) => s.id === ev.run.session_id);
        if (!session) return;

        session.title = ev.session_title;
        session.status = 'streaming';
        session.updated_at = ev.user_message.created_at;

        const userMsg = mapRustMessage(ev.user_message);
        const assistantMsg = mapRustMessage(ev.assistant_message);
        const prov = this.getProvider(assistantMsg.provider_id);
        if (prov) assistantMsg.transport_kind = prov.transport;

        if (this.isStepIsolatedFromDriverBinding(ev.run, ev.step.step_id)) {
          this.isolatedTurnMessageIds.add(assistantMsg.id);
        }

        if (!session.messages.some((m) => m.id === userMsg.id)) {
          session.messages.push(userMsg);
        }
        if (!session.messages.some((m) => m.id === assistantMsg.id)) {
          this.turnStartTimes.set(assistantMsg.id, Date.now());
          session.messages.push(assistantMsg);
        }
        break;
      }

      case 'gate_awaiting_decision': {
        this.upsertWorkflowRun(ev.run);
        const session = this.sessions.find((s) => s.id === ev.run.session_id);
        if (session && session.status === 'streaming') {
          session.status = 'idle';
        }
        break;
      }

      case 'check_completed': {
        this.upsertWorkflowRun(ev.run);
        break;
      }

      case 'run_updated': {
        const prev = this.workflowRuns.find((r) => r.id === ev.run.id)?.status;
        this.upsertWorkflowRun(ev.run);
        const session = this.sessions.find((s) => s.id === ev.run.session_id);
        if (
          session &&
          (ev.run.status === 'completed' ||
            ev.run.status === 'aborted' ||
            ev.run.status === 'interrupted' ||
            ev.run.status === 'unknown')
        ) {
          if (session.status === 'streaming') session.status = 'idle';
        }
        if (prev !== 'completed' && ev.run.status === 'completed') {
          this.pushToast(`Workflow "${ev.run.workflow_title}" completed.`, 'success');
        }
        break;
      }
    }
  }

  openWorkflowLauncher(workflowId?: string) {
    this.activeView = 'chat';
    if (this.activeSession.mode !== 'work') {
      if (this.workspaces.length > 0) {
        this.switchMode('work', this.workspaces[0].id);
      } else {
        this.pushToast('Add and select a project folder in the sidebar first.', 'warning');
        return;
      }
    }
    if (workflowId) {
      this.preselectedWorkflowId = workflowId;
    }
    this.modelPickerOpen = false;
    this.workflowPickerOpen = true;
    void this.refreshWorkflowsAndSkills();
  }

  async refreshWorkflowsAndSkills() {
    if (!this.isDesktop) return;
    try {
      const [wfs, discovered] = await Promise.all([
        transport.listWorkflows(),
        transport.listSkills(this.activeSession?.workspace_id ?? null)
      ]);
      this.workflows = wfs;
      this.skills = discovered;
    } catch {
      // Keep existing state on transient error.
    }
  }

  async addSkillDir(dirPath: string) {
    const clean = dirPath.trim();
    if (!clean) return;
    if (this.skillDirs.includes(clean)) return;
    const next = [...this.skillDirs, clean];
    this.skillDirs = next;
    if (this.isDesktop) {
      try {
        this.skills = await transport.updateSkillDirs(
          next,
          this.activeSession?.workspace_id ?? null
        );
        this.pushToast(`Added skill directory (${this.skills.length} skills discovered).`, 'success');
      } catch (error: unknown) {
        this.pushToast(String(error), 'error');
      }
    }
  }

  async removeSkillDir(dirPath: string) {
    const next = this.skillDirs.filter((d) => d !== dirPath);
    this.skillDirs = next;
    if (this.isDesktop) {
      try {
        this.skills = await transport.updateSkillDirs(
          next,
          this.activeSession?.workspace_id ?? null
        );
      } catch (error: unknown) {
        this.pushToast(String(error), 'error');
      }
    }
  }

  async startWorkflow(
    workflowId: string,
    userGoal: string,
    checkCommands?: Record<string, string>,
    skipChecks?: string[]
  ) {
    const session = this.activeSession;
    if (!session) return false;
    if (session.mode !== 'work' || !session.workspace_id) {
      this.pushToast('Switch to a Work project session before starting a workflow.', 'warning');
      return false;
    }
    const cleanGoal = userGoal.trim();
    if (!cleanGoal) {
      this.pushToast('Enter a task goal to start the workflow.', 'warning');
      return false;
    }
    const provider = this.activeProvider;
    const model = this.activeModel;
    if (!provider.enabled) {
      this.pushToast(`${provider.name} is disabled.`, 'warning');
      return false;
    }
    if (!this.isDesktop) {
      this.pushToast('Launch the Cockpit desktop app to run live workflows.', 'warning');
      return false;
    }

    const cleanedCommands: Record<string, string> = {};
    if (checkCommands) {
      for (const [stepId, cmd] of Object.entries(checkCommands)) {
        const trimmed = cmd.trim();
        if (trimmed) cleanedCommands[stepId] = trimmed;
      }
    }

    try {
      const run = await transport.startWorkflowRun({
        sessionId: session.id,
        workflowId,
        providerId: provider.id,
        modelId: model.model_id,
        userGoal: cleanGoal,
        reasoningEffort: session.reasoning_effort,
        checkCommands: cleanedCommands,
        skipChecks: skipChecks ?? []
      });
      this.upsertWorkflowRun(run);
      this.workflowPickerOpen = false;
      return true;
    } catch (error: unknown) {
      this.pushToast(String(error), 'error');
      return false;
    }
  }

  async decideWorkflowGate(
    runId: string,
    gateId: string,
    gateRevision: number,
    decision: GateDecisionPayload
  ) {
    if (this.submittingGateRunId) return;
    this.submittingGateRunId = runId;
    try {
      const updated = await transport.decideGate(runId, gateId, gateRevision, decision);
      this.upsertWorkflowRun(updated);
    } catch (error: unknown) {
      if (error instanceof GateConflictError) {
        this.upsertWorkflowRun(error.run);
        this.pushToast('Gate was already updated elsewhere; refreshed to latest state.', 'warning');
      } else {
        this.pushToast(String(error), 'error');
      }
    } finally {
      this.submittingGateRunId = null;
    }
  }

  async abortWorkflow(runId: string, note?: string) {
    try {
      const aborted = await transport.abortWorkflowRun(runId, note ?? null);
      this.upsertWorkflowRun(aborted);
      this.pushToast('Workflow aborted.', 'info');
    } catch (error: unknown) {
      this.pushToast(String(error), 'error');
    }
  }

  async resumeWorkflow(runId: string, confirmUnknown = false) {
    try {
      const resumed = await transport.resumeWorkflowRun(runId, confirmUnknown);
      this.upsertWorkflowRun(resumed);
    } catch (error: unknown) {
      if (error instanceof GateConflictError) {
        this.upsertWorkflowRun(error.run);
        this.pushToast(error.message, 'warning');
      } else {
        this.pushToast(String(error), 'error');
      }
    }
  }
}

export const cockpit = new CockpitStore();
