import {
  allowedConfig, allowedInstruction, ModelCatalog, allowedProvider, concreteId, policyError, retiredId, selectionError
} from '$lib/modelPolicy';
import { watchUsage, type RefreshMode } from './usageRefresh';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import {
  ConsultTimeoutError,
  ConsultToolLimitError,
  GateConflictError,
  transport,
  type BootstrapPayload,
  type ConsultRequest,
  type TurnEventEnvelope,
  type ToolApproval,
  type ToolDecision,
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
  BillingMode,
  ContinuationPolicy,
  ContinuationPolicyInput,
  DaemonDelegationEvent,
  DaemonNotificationEvent,
  DeadlineConfig,
  DelegationNode,
  GateDecisionPayload,
  GrokOAuthFlowStatus,
  InstructionDoc,
  Message,
  MilestoneBudgetInput,
  MilestoneBudgetSummary,
  MilestoneSummary,
  MilestoneUsageReport,
  Mode,
  ModelSpec,
  PermissionOverride,
  PermissionProfile,
  ProviderProfile,
  ProviderQuota,
  ReasoningEffort,
  RunSummary,
  RunSummaryPage,
  RightDrawerTab,
  Session,
  SessionBinding,
  SkillSummary,
  ThemePreference,
  TimeoutsConfig,
  ToastNotice,
  ToolInvocation,
  ToolLimitsConfig,
  TriggerSummary,
  TurnEvent,
  UsageEvent,
  WikiPage,
  WorkerStatus,
  WorkflowRun,
  WorkflowStepRun,
  WorkflowSummary,
  Workspace,
  WorkspaceSnapshot
} from '$lib/types/cockpit';
import { computeCacheHitRate, quickHashHex } from '$lib/utils/format';
import { findWorkflow } from '$lib/utils/workflows';

const ANTIGRAVITY_PAUSED = "Antigravity is issuing 429's, please switch to a different provider or take a break.";
const STORAGE_THEME_KEY = 'cockpit.theme.v1';
const STORAGE_DESKTOP_NOTIFY_KEY = 'cockpit.desktop_notifications.v1';
const STORAGE_PREFERRED_EFFORT_KEY = 'cockpit.preferredEffort';
const EFFORT_ORDER: ReasoningEffort[] = ['low', 'medium', 'high', 'xhigh'];
const VALID_EFFORTS = new Set<string>(EFFORT_ORDER);

function validEffort(raw: unknown): ReasoningEffort | null {
  return typeof raw === 'string' && VALID_EFFORTS.has(raw) ? (raw as ReasoningEffort) : null;
}

function readPreferredEffort(): ReasoningEffort | null {
  if (typeof window === 'undefined' || typeof window.localStorage === 'undefined') return null;
  try {
    return validEffort(window.localStorage.getItem(STORAGE_PREFERRED_EFFORT_KEY));
  } catch {
    return null;
  }
}

function writePreferredEffort(effort: ReasoningEffort) {
  if (typeof window === 'undefined' || typeof window.localStorage === 'undefined') return;
  try {
    window.localStorage.setItem(STORAGE_PREFERRED_EFFORT_KEY, effort);
  } catch {
    // Ignore storage write errors.
  }
}

function closestEffort(target: ReasoningEffort, supported: ReasoningEffort[]): ReasoningEffort {
  const targetIdx = EFFORT_ORDER.indexOf(target);
  let best = supported[0];
  let bestDist = Number.POSITIVE_INFINITY;
  for (const level of supported) {
    const idx = EFFORT_ORDER.indexOf(level);
    const dist = targetIdx >= 0 && idx >= 0 ? Math.abs(idx - targetIdx) : Number.POSITIVE_INFINITY;
    if (dist < bestDist) {
      bestDist = dist;
      best = level;
    }
  }
  return best;
}

const DEFAULT_TOOL_LIMITS: ToolLimitsConfig = {
  default_max_rounds: 32,
  board_consultation_max_rounds: 24,
  swarm_worker_max_rounds: 40,
  swarm_verifier_max_rounds: 32,
  on_limit: 'final_synthesis',
  require_explicit_worker_status: true,
  providers: {}
};

const DEFAULT_TIMEOUTS: TimeoutsConfig = {
  acp_prompt: { inactivity_secs: 180, total_secs: 600 },
  board_consultation: { inactivity_secs: 90, total_secs: 180 },
  swarm_planning: { inactivity_secs: 60, total_secs: 90 },
  swarm_worker: { inactivity_secs: 300, total_secs: 900 },
  swarm_verifier: { inactivity_secs: 300, total_secs: 900 },
  provider_default: { inactivity_secs: 300, total_secs: 900 },
  providers: {}
};

const DEFAULT_CONTINUATION: ContinuationPolicyInput = {
  enabled: false,
  max_iterations: 5,
  max_duration_secs: 3600,
  max_tokens: null,
  max_cost_usd: null,
  max_consecutive_failures: 2,
  pause_on_human_decision: true
};

const DEFAULT_BUDGETS: MilestoneBudgetInput = {
  max_tokens: null,
  max_cost_usd: null,
  max_elapsed_secs: null,
  warning_threshold_pct: 80,
  stop_threshold_pct: 100,
  unavailable_telemetry_policy: 'allow_with_warning'
};

type ComposerDraft = { text: string; attachments: AttachmentItem[] };

function isFinalRun(run: WorkflowRun) {
  return run.status === 'completed' || run.status === 'aborted';
}

// A history refresh can replace an unchanged object. Conversely, a new
// attempt or gate revision can arrive within the same timestamp second.
function sameRunProgress(a: WorkflowRun, b: WorkflowRun) {
  const last = a.steps.at(-1);
  const other = b.steps.at(-1);
  return a.status === b.status && a.current_step_idx === b.current_step_idx &&
    last?.id === other?.id && last?.status === other?.status &&
    last?.gate_revision === other?.gate_revision;
}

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
    reasoning_effort: validEffort(m.reasoning_effort) ?? undefined,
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
      target_provider_session_id: t.target_provider_session_id ?? undefined,
      worker_status: typeof t.args_json?.status === 'string' ? (t.args_json.status as WorkerStatus) : undefined,
      missing_prerequisites: Array.isArray(t.args_json?.missing_prerequisites)
        ? t.args_json.missing_prerequisites.filter((x): x is string => typeof x === 'string')
        : undefined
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
    tool_limit_reached: Boolean(
      m.tool_limit_reached ||
        m.stop_reason === 'tool_round_limit_synthesized' ||
        m.stop_reason === 'tool_round_limit'
    ),
    created_at: m.created_at
  };
}

export function mapRustSession(
  s: RustSessionRecord,
  existing?: Session,
  providers?: ProviderProfile[]
): Session {
  // Preserve transcript attribution. A retired selection is unusable until
  // the worker supplies a migrated default or the user chooses a new model.
  const blocked = retiredId(s.active_provider) || retiredId(s.active_model);
  const providerDefaultEffort = validEffort(
    providers?.find((p) => p.id === s.active_provider)?.default_effort
  );
  const resolvedEffort =
    validEffort(s.reasoning_effort) ??
    validEffort(existing?.reasoning_effort) ??
    readPreferredEffort() ??
    providerDefaultEffort ??
    'medium';
  return {
    id: s.id,
    workspace_id: s.workspace_id,
    mode: s.mode,
    approval_policy: s.approval_policy ?? 'manual',
    permission_profile: s.permission_profile ?? s.permission_overrides?.profile_name ?? null,
    permission_overrides: s.permission_overrides ?? null,
    title: s.title,
    active_provider: blocked ? '' : s.active_provider ?? '',
    active_model: blocked ? '' : s.active_model ?? '',
    reasoning_effort: resolvedEffort,
    status: s.status,
    created_at: s.created_at,
    updated_at: s.updated_at,
    messages: s.messages.map(mapRustMessage),
    bindings: s.bindings.filter(b => ![b.provider_id, b.transport_kind, b.model_id].some(retiredId))
  };
}

class CockpitStore {
  private readonly emptySession: Session = {
    id: '', workspace_id: null, mode: 'chat', title: 'New chat', approval_policy: 'manual',
    active_provider: '', active_model: '', reasoning_effort: 'medium', status: 'idle',
    created_at: '', updated_at: '', messages: [], bindings: []
  };

  private readonly noProvider: ProviderProfile = {
    id: '', name: '', enabled: false, accent: 'codex', transport: '', billing_mode: 'subscription',
    models: [],
    health: { reachable: false, authenticated: null, checked_at: '', version: null, message: null },
    capabilities: {
      supports_resume: false, supports_streaming: false, supports_native_tools: false,
      supports_mcp_injection: false, supports_attachments: false, supports_tool_disable: false,
      supports_readonly_sandbox: false, usage_granularity: 'none'
    }
  };

  private preferredProvider(workspace?: Workspace | null) {
    // Only the worker knows the configured replacement tier. A stale default
    // must never fall through to the first healthy provider.
    if (retiredId(workspace?.default_provider) || retiredId(workspace?.default_model)) return;
    const available = this.providers.filter(p =>
      this.providerStatus(p) === 'READY'
    );
    if (workspace?.default_provider === 'codex') {
      return available.find(p => p.id === 'codex'
        && (!workspace.default_model || p.models.some(m => m.model_id === workspace.default_model)));
    }
    return available.find(p => p.id === workspace?.default_provider)
      ?? available.find(p => p.transport === 'agy_acp')
      ?? available.find(p => p.id === 'codex')
      ?? available[0];
  }

  readonly composerDrafts = new SvelteMap<string, ComposerDraft>();
  providers = $state<ProviderProfile[]>([]);
  workspaces = $state<Workspace[]>([]);
  sessions = $state<Session[]>([]);
  usageEvents = $state<UsageEvent[]>([]);
  quotas = $state<ProviderQuota[]>([]);
  workflows = $state<WorkflowSummary[]>([]);
  triggers = $state<TriggerSummary[]>([]);
  workflowRuns = $state<WorkflowRun[]>([]);
  compactRuns = $state(false);
  olderRunsCursor = $state<string | null>(null);
  private snapshotEpoch = 0;
  private providerVersion = 0;
  private runDetails = new Map<string, { revision?: number; promise: Promise<boolean> }>();
  readonly detailErrors = new SvelteMap<string, string>();
  activeRunsError = $state('');
  selectedRunId = $state<string | null>(null);
  refreshingRuns = $state(false);
  runsError = $state('');
  skillDirs = $state<string[]>([]);
  skills = $state<SkillSummary[]>([]);
  editingWorkflowTarget = $state<{
    id: string;
    scope: 'global' | 'workspace';
    workspaceId?: string | null;
  } | null>(null);

  private view = $state<ActiveView>('chat');
  workflowExitGuard: ((proceed: () => void) => void) | null = null;
  get activeView() {
    return this.view;
  }
  set activeView(next: ActiveView) {
    if (this.view === 'workflows' && next !== 'workflows' && this.workflowExitGuard) {
      this.workflowExitGuard(() => { this.view = next; });
      return;
    }
    this.view = next;
  }
  activeSessionId = $state<string>('');
  workspaceFilter = $state<string>('all');
  sidebarSearch = $state('');
  sidebarCollapsed = $state(false);
  projectsSectionOpen = $state(true);
  chatsSectionOpen = $state(true);
  limitsSectionOpen = $state(true);
  expandedProjects = $state<Record<string, boolean>>({});
  rightDrawerOpen = $state(false);
  rightDrawerTab = $state<RightDrawerTab>('subagents');
  selectedSubagentId = $state<string | null>(null);

  modelPickerOpen = $state(false);
  workflowPickerOpen = $state(false);
  launchTarget = $state<{ id: string; scope: string; workspaceId: string } | null>(null);
  private inventoryRequest = 0;
  readonly pendingRunActions = new SvelteSet<string>();
  settingsOpen = $state(false);
  commandPaletteOpen = $state(false);
  usagePopoverOpen = $state(false);

  theme = $state<ThemePreference>('dark');
  defaultApprovalPolicy = $state<ApprovalPolicy>('manual');
  desktopNotificationsEnabled = $state(true);
  timeouts = $state<TimeoutsConfig>({ ...DEFAULT_TIMEOUTS, providers: {} });
  toolLimits = $state<ToolLimitsConfig>({ ...DEFAULT_TOOL_LIMITS, providers: {} });
  permissionProfiles = $state<Record<string, PermissionProfile>>({});
  defaultPermissionProfile = $state<string | null>(null);
  continuationDefaults = $state<ContinuationPolicyInput>({ ...DEFAULT_CONTINUATION });
  budgetDefaults = $state<MilestoneBudgetInput>({ ...DEFAULT_BUDGETS });
  delegations = $state<DelegationNode[]>([]);
  milestones = $state<MilestoneSummary[]>([]);
  selectedMilestoneId = $state<string>('');
  milestoneUsageReport = $state<MilestoneUsageReport | null>(null);
  milestoneBudget = $state<MilestoneBudgetSummary | null>(null);
  sessionContinuations = $state<Record<string, ContinuationPolicy>>({});
  notifications = $state<DaemonNotificationEvent[]>([]);

  isDesktop = $state(transport.isDesktop);
  daemonStatus = $state<DaemonConnectionStatus>(transport.isDesktop ? 'disconnected' : 'connected');
  daemonMode = $state<string | null>(null);
  bootstrapped = $state(false);
  setupOpen = $state(false);
  boardRequest = $state('');
  configureRequest = $state<{ session: string; goal: string }>();
  boardRevision = $state(0);
  toolApprovals = $state<ToolApproval[]>([]);
  private approvalRevision = 0;
  private loadingApprovals = false;
  private pendingTurns = new Map<string, TurnEventEnvelope[]>();
  liveProviderIds = $state<string[]>([]);
  checkingProviderId = $state<string | null>(null);
  installingProviderId = $state<string | null>(null);
  checkingQuotas = $state(false);
  grokOAuth = $state<GrokOAuthFlowStatus | null>(null);
  grokOAuthProviderId = $state<string | null>(null);
  grokOAuthBusy = $state(false);
  apiKeySaving = $state(false);
  toasts = $state<ToastNotice[]>([]);

  private grokOAuthGeneration = 0;
  private grokOAuthPoll: ReturnType<typeof setTimeout> | undefined;
  private activeControllers = new Map<string, StreamController>();
  private turnStartTimes = new Map<string, number>();
  private isolatedTurnMessageIds = new Set<string>();
  private unlistenTurns: (() => void) | null = null;
  private unlistenWorkflows: (() => void) | null = null;
  private unlistenDelegations: (() => void) | null = null;
  private unlistenNotifications: (() => void) | null = null;
  private unlistenResync: (() => void) | null = null;
  private unlistenStatus: (() => void) | null = null;
  private resyncInFlight = false;

  get activeSession(): Session {
    return this.sessions.find((s) => s.id === this.activeSessionId) ?? this.sessions[0] ?? this.emptySession;
  }

  get activeWorkspace(): Workspace | null {
    const wsId = this.activeSession?.workspace_id;
    if (!wsId) return null;
    return this.workspaces.find((w) => w.id === wsId) ?? null;
  }

  get activeProvider(): ProviderProfile {
    const s = this.activeSession;
    return this.providers.find((p) => p.id === s?.active_provider) ?? this.noProvider;
  }

  get activeModel(): ModelSpec {
    const p = this.activeProvider;
    const s = this.activeSession;
    return p.models.find((m) => m.model_id === s?.active_model) ?? {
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

  private pauseAntigravity() {
    this.providerVersion++;
    for (const p of this.providers) {
      if (p.transport === 'agy_acp' || p.transport === 'agy_cli') {
        p.health = { ...p.health, reachable: false, message: ANTIGRAVITY_PAUSED };
      }
    }
    if (!this.toasts.some(t => t.message === ANTIGRAVITY_PAUSED)) {
      this.pushToast(ANTIGRAVITY_PAUSED, 'warning');
    }
  }

  providerStatus(p: ProviderProfile) {
    if (!p.enabled) return 'DISABLED';
    if (p.health.message === ANTIGRAVITY_PAUSED) return 'PAUSED';
    if (this.policyProblem || this.daemonStatus !== 'connected' || this.syncProblem || !this.liveProviderIds.includes(p.id) || !p.health.reachable) return 'OFFLINE';
    if (p.health.authenticated === false) return p.transport === 'grok_api' ? 'NO KEY' : 'SIGN IN';
    if (p.health.authenticated !== true && p.billing_mode !== 'local') return 'UNVERIFIED';
    if (!p.models.length) return 'NO MODELS';
    if (p.health.stale || p.health.models_stale) return 'STALE';
    return 'READY';
  }

  // Preserve the user's explicit model choice while a probe is outstanding.
  // Only verified observations count toward readiness and automatic defaults.
  canTryProvider(p: ProviderProfile) {
    return ['READY', 'UNVERIFIED', 'STALE'].includes(this.providerStatus(p));
  }

  get canTryActiveModel() {
    return this.canTryProvider(this.activeProvider)
      && !!this.getModel(this.activeProvider.id, this.activeSession.active_model);
  }

  get activeModelReady() {
    return this.providerStatus(this.activeProvider) === 'READY'
      && !!this.getModel(this.activeProvider.id, this.activeSession.active_model);
  }

  get healthyProviderCount(): number {
    return this.providers.filter(p => this.providerStatus(p) === 'READY').length;
  }

  // Initialization & desktop bootstrap
  initTheme() {
    if (typeof window === 'undefined') return;
    const saved = window.localStorage.getItem(STORAGE_THEME_KEY) as ThemePreference | null;
    if (saved === 'dark' || saved === 'light' || saved === 'system') {
      this.theme = saved;
    }
    const savedNotify = window.localStorage.getItem(STORAGE_DESKTOP_NOTIFY_KEY);
    if (savedNotify === 'false' || savedNotify === '0') {
      this.desktopNotificationsEnabled = false;
    } else if (savedNotify === 'true' || savedNotify === '1') {
      this.desktopNotificationsEnabled = true;
    }
    this.applyTheme();
  }

  setDesktopNotifications(enabled: boolean) {
    this.desktopNotificationsEnabled = enabled;
    if (typeof window !== 'undefined' && typeof window.localStorage !== 'undefined') {
      window.localStorage.setItem(STORAGE_DESKTOP_NOTIFY_KEY, enabled ? 'true' : 'false');
    }
  }

  async notifyDesktop(title: string, body: string, opts?: { alwaysNotify?: boolean }) {
    if (!this.desktopNotificationsEnabled) return;
    if (typeof window === 'undefined' || typeof document === 'undefined') return;
    const unfocused = !document.hasFocus() || document.visibilityState !== 'visible';
    if (!opts?.alwaysNotify && !unfocused) return;

    if (isTauri()) {
      try {
        await invoke('notify_desktop', { title, body });
      } catch {
        // Ignore notification errors if window is unavailable.
      }
      return;
    }

    if ('Notification' in window) {
      if (window.Notification.permission === 'granted') {
        new window.Notification(title, { body });
      } else if (window.Notification.permission === 'default') {
        try {
          const perm = await window.Notification.requestPermission();
          if (perm === 'granted') {
            new window.Notification(title, { body });
          }
        } catch {
          // Ignore permission prompt failures.
        }
      }
    }
  }

  private readonly modelCatalog = new ModelCatalog();

  private hydrateProviders(providers: BootstrapPayload['providers']) {
    const nowIso = new Date().toISOString();
    const accents: Array<ProviderProfile['accent']> = [
      'gemini',
      'codex',
      'opencode',
      'ollama',
      'grok'
    ];
    const wasPaused = this.providers.some(p => this.providerStatus(p) === 'PAUSED');
    providers = providers.filter(allowedProvider);
    this.liveProviderIds = providers.map(p => p.id);
    this.providers = providers.map((bp, index): ProviderProfile => {
      const { models, catalog } = this.modelCatalog.filter(bp.id, bp.models, bp.model_catalog ?? []);
      const hydratedModels: ModelSpec[] = models.map((m) => ({
        provider_id: m.provider_id,
        model_id: m.model_id,
        display_name: m.display_name,
        context_window: m.context_window,
        supports_reasoning: Boolean(m.supports_reasoning),
        supports_attachments: bp.capabilities?.supports_attachments ?? true,
        ...(m.effort_levels?.length ? { effort_levels: m.effort_levels } : {})
      }));
      const isHttp = bp.transport === 'openai_compat';
      const directChatGpt = bp.transport === 'chatgpt_plan';
      const directGrok = bp.transport === 'grok_oauth' || bp.transport === 'grok_api';
      const fallbackModels: ModelSpec[] =
        hydratedModels.length > 0 || !isHttp
          ? hydratedModels
          : catalog.map((mid) => ({
              provider_id: bp.id,
              model_id: mid,
              display_name: mid,
              context_window: null,
              supports_reasoning: false,
              supports_attachments: bp.capabilities?.supports_attachments ?? true
            }));
      const displayName =
        bp.display_name ||
        bp.id
          .split(/[-_]+/)
          .filter(Boolean)
          .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
          .join(' ');
      return {
        id: bp.id,
        name: displayName || bp.id,
        enabled: bp.enabled,
        is_builtin: bp.is_builtin,
        accent: directGrok ? 'grok' : accents.find(a => a === bp.id || bp.id === a + '-cloud' || bp.id === a + '-go') ?? accents[index % accents.length],
        available_transports: bp.id === 'gemini' ? [
          { id: 'agy_acp', label: 'agy ACP', note: '' }
        ] : undefined,
        transport: bp.transport,
        billing_mode: bp.billing_mode ?? (isHttp || bp.transport === 'grok_api' ? 'payg' : 'subscription'),
        binary: bp.binary ?? undefined,
        base_url: bp.base_url ?? undefined,
        api_key_env: bp.api_key_env ?? undefined,
        api_key_file: bp.api_key_file ?? undefined,
        default_effort: (bp.default_effort as ReasoningEffort | null) ?? undefined,
        model_catalog: catalog,
        credits_balance_usd: bp.credits_balance_usd ?? null,
        input_price_per_mtok: bp.input_price_per_mtok ?? null,
        output_price_per_mtok: bp.output_price_per_mtok ?? null,
        timeouts: bp.timeouts ?? null,
        tool_limits: bp.tool_limits ?? null,
        capabilities: bp.capabilities ?? {
          supports_resume: !isHttp && !directChatGpt && !directGrok,
          supports_streaming: true,
          supports_native_tools: !isHttp,
          supports_mcp_injection: !isHttp && !directChatGpt && !directGrok,
          supports_attachments: !directChatGpt,
          supports_tool_disable: true,
          supports_readonly_sandbox: !isHttp,
          usage_granularity: 'exact_tokens'
        },
        health: { ...bp.health, checked_at: bp.checked_at ?? (bp.health_stale ? '' : nowIso),
          stale: bp.health_stale, models_stale: bp.models_stale },
        models: fallbackModels
      };
    });

    if (!wasPaused && this.providers.some(p => this.providerStatus(p) === 'PAUSED')) {
      this.pauseAntigravity();
    }
  }

  private async hydrateFromBootstrap(data: BootstrapPayload, preserveSelection: boolean, deferChat = false) {
    this.policyProblem = data.modelPolicy === false ? policyError : '';
    this.hydrateProviders(data.providers);
    this.workspaces = data.workspaces.map((w) => ({
      id: w.id,
      name: w.name,
      root_path: w.root_path,
      branch: '',
      default_provider: w.default_provider ?? '',
      default_model: w.default_model ?? '',
      project_md: '',
      memory_md: '',
      memory_sha256: '',
      git_changes: [],
      indexed_files: [],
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
    if (!this.checkingQuotas) this.quotas = data.quotas.filter(q => !retiredId(q.provider_id) && !retiredId(q.provider_name));
    if (data.workflows && this.activeView !== 'workflows' && !this.workflowPickerOpen) {
      this.workflows = data.workflows;
    }
    if (data.skill_dirs) {
      this.skillDirs = data.skill_dirs;
    }
    if (data.skills && this.activeView !== 'workflows' && !this.workflowPickerOpen) {
      this.skills = data.skills;
    }
    if (data.timeouts) {
      this.timeouts = {
        ...DEFAULT_TIMEOUTS,
        ...data.timeouts,
        providers: data.timeouts.providers ?? {}
      };
    }
    if (data.tool_limits) {
      this.toolLimits = {
        ...DEFAULT_TOOL_LIMITS,
        ...data.tool_limits,
        providers: data.tool_limits.providers ?? {}
      };
    }
    if (data.permission_profiles) {
      this.permissionProfiles = data.permission_profiles;
    }
    if (data.default_permission_profile !== undefined) {
      this.defaultPermissionProfile = data.default_permission_profile ?? null;
    }
    if (data.continuation) {
      this.continuationDefaults = data.continuation;
    }
    if (data.budgets) {
      this.budgetDefaults = data.budgets;
    }

    // Hydrate persisted SQLite sessions (or create one fresh persisted chat)
    for (const id of this.composerDrafts.keys()) {
      if (!data.sessions.some(s => s.id === id)) this.composerDrafts.delete(id);
    }
    if (data.sessions.length > 0) {
      const existingById = new Map(this.sessions.map((s) => [s.id, s]));
      this.sessions = data.sessions.map((s) =>
        mapRustSession(s, existingById.get(s.id), this.providers)
      );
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
      this.sessions = [];
      this.activeSessionId = '';
      if (!deferChat && !this.policyProblem) await this.createInitialChat(this.snapshotEpoch);
    }
  }

  private async createInitialChat(epoch: number) {
    const fallbackProv = this.preferredProvider();
    const created = await transport.createSession({
      workspace_id: null,
      mode: 'chat',
      title: 'New chat',
      active_provider: fallbackProv?.id ?? null,
      active_model: fallbackProv?.models[0]?.model_id ?? null,
      reasoning_effort: readPreferredEffort() ?? validEffort(fallbackProv?.default_effort) ?? 'medium'
    });
    if (created && epoch === this.snapshotEpoch && !this.disposed && !this.sessions.length) {
      const mapped = mapRustSession(created, undefined, this.providers);
      this.sessions = [mapped];
      this.activeSessionId = mapped.id;
    }
  }

  private async refreshProviderSnapshot(epoch: number, firstChat: boolean) {
    const version = this.providerVersion;
    const providers = await transport.providerSnapshot().catch(() => null);
    if (epoch !== this.snapshotEpoch || this.disposed) return;
    // A manual check, edit or removal while probes were in flight takes precedence.
    if (providers && version === this.providerVersion) this.hydrateProviders(providers);
    if (firstChat && !this.sessions.length) {
      try {
        await this.createInitialChat(epoch);
      } catch (error) {
        if (epoch !== this.snapshotEpoch || this.disposed || this.sessions.length) return;
        this.syncProblem = String(error);
        this.scheduleSync(5000);
      }
    }
  }

  daemonHost = $state('');
  syncProblem = $state('');
  policyProblem = $state('');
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
      const epoch = ++this.snapshotEpoch;
      this.runDetails.clear();
      const runsBefore = new Map(this.workflowRuns.map((run) => [run.id, run]));
      const data = await transport.bootstrap();
      if (this.disposed || !data) return;
      if (this.pendingTurns.size) {
        this.syncAgain = true;
        return;
      }
      this.compactRuns = !!data.active_runs;
      this.activeRunsError = '';
      this.detailErrors.clear();
      if (data.active_runs) {
        // Publish page one synchronously. Later pages and live provider probes
        // may take seconds and must not block navigation or Stop.
        void this.reconcileActiveRuns(data.active_runs, runsBefore, epoch);
      } else if (data.workflow_runs) this.mergeWorkflowRuns(data.workflow_runs, runsBefore);
      await this.hydrateFromBootstrap(data, this.bootstrapped, !!data.active_runs);
      if (data.active_runs) {
        if (!this.policyProblem) void this.refreshProviderSnapshot(epoch, !data.sessions.length);
        this.loadActiveDetail();
        void this.refreshWorkflowRuns();
      }
      if (!this.bootstrapped) {
        const initialWsId = this.activeSession?.workspace_id ?? this.workspaces[0]?.id;
        if (initialWsId) void this.refreshWorkspaceSnapshot(initialWsId);
        this.setupOpen = !this.policyProblem && !!this.liveProviderIds.length && !localStorage.getItem('cockpit.setup.v1');
        void this.refreshMilestones();
        void this.refreshDelegations();
      }
      // Streaming text is finalized in SQLite at turn completion. Replace
      // partial deltas with the authoritative transcript after reattachment.
      if (data.sessions.some(s => s.status === 'streaming') || this.toolApprovals.length) {
        void this.refreshApprovals();
      }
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

    this.unlistenDelegations = transport.subscribeDelegationEvents((ev) => {
      this.applyDelegationEvent(ev);
    });

    this.unlistenNotifications = transport.subscribeNotificationEvents((ev) => {
      this.applyNotificationEvent(ev);
    });

    this.unlistenTurns = await transport.subscribeTurnEvents((env) => {
      if (env.event.type === 'tool_approvals_changed') {
        void this.refreshApprovals();
        void this.notifyDesktop('Approval needed', 'A tool action requires your decision.');
        return;
      }
      if (env.event.type === 'turn_error' && env.event.message.includes(ANTIGRAVITY_PAUSED)) {
        this.pauseAntigravity();
      }
      const terminal = env.event.type === 'turn_complete' || env.event.type === 'turn_error';
      if (terminal) this.dismissApprovals(env.session_id);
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
    this.usageWatcher = watchUsage(
      () => this.usagePopoverOpen || this.activeView === 'usage' || this.activeView === 'providers',
      mode => void this.refreshQuotas(mode)
    );

    return () => {
      this.dismissGrokOAuth();
      this.grokOAuthBusy = false;
      this.usageWatcher?.stop();
      this.usageWatcher = undefined;
      this.disposed = true;
      clearTimeout(this.retrySync);
      this.retrySync = undefined;
      window.removeEventListener('online', resume);
      document.removeEventListener('visibilitychange', resume);
      this.unlistenTurns?.();
      this.unlistenTurns = null;
      this.unlistenWorkflows?.();
      this.unlistenWorkflows = null;
      this.unlistenDelegations?.();
      this.unlistenDelegations = null;
      this.unlistenNotifications?.();
      this.unlistenNotifications = null;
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

  private usageWatcher?: ReturnType<typeof watchUsage>;

  checkUsageAge() {
    this.usageWatcher?.check();
  }

  async refreshQuotas(mode: RefreshMode = 'manual') {
    if (this.policyProblem || this.checkingQuotas) return;
    this.checkingQuotas = true;
    try {
      this.quotas = (await transport.checkProviderQuotas(mode)).filter(q => !retiredId(q.provider_id) && !retiredId(q.provider_name));
    } catch {
      this.quotas = [];
      this.pushToast('Could not refresh account usage.', 'warning');
    } finally {
      this.usageWatcher?.mark();
      this.checkingQuotas = false;
    }
  }

  selectSession(sessionId: string) {
    if (this.activeView === 'workflows' && this.workflowExitGuard) {
      this.workflowExitGuard(() => {
        this.view = 'chat';
        this.selectSession(sessionId);
      });
      return;
    }
    if (this.activeSessionId !== sessionId) this.workflowPickerOpen = false;
    this.activeSessionId = sessionId;
    this.loadActiveDetail();
    if (this.daemonMode === 'remote') localStorage.setItem('cockpit.session:' + this.daemonHost, sessionId);
    this.activeView = 'chat';
    const session = this.sessions.find((s) => s.id === sessionId);
    if (session?.mode === 'chat') {
      this.rightDrawerOpen = false;
    } else if (session?.workspace_id) {
      void this.refreshWorkspaceSnapshot(session.workspace_id);
    }
    const subs = this.activeSessionSubagents;
    this.selectedSubagentId = subs.length > 0 ? subs[subs.length - 1].id : null;
  }

  async createSession(mode: Mode, workspaceId?: string | null) {
    if (this.activeView === 'workflows' && this.workflowExitGuard) {
      this.workflowExitGuard(() => {
        this.view = 'chat';
        void this.createSession(mode, workspaceId);
      });
      return;
    }
    const ws =
      mode === 'work'
        ? this.getWorkspace(workspaceId ?? this.workspaces[0]?.id ?? null)
        : undefined;

    const preferredProv = this.preferredProvider(ws);
    const providerId = preferredProv?.id ?? '';
    const modelId = (ws?.default_provider === providerId
      ? preferredProv?.models.find(m => m.model_id === ws.default_model)
      : undefined)?.model_id ?? preferredProv?.models[0]?.model_id ?? '';
    const title = mode === 'work' ? `New ${ws?.name ?? 'work'} session` : 'New chat';
    const initialEffort =
      readPreferredEffort() ?? validEffort(preferredProv?.default_effort) ?? 'medium';

    let newSession: Session;
    if (this.isDesktop) {
      const created = await transport.createSession({
        workspace_id: ws?.id ?? null,
        mode,
        title,
        active_provider: providerId || null,
        active_model: modelId || null,
        reasoning_effort: initialEffort
      });
      if (created) {
        newSession = mapRustSession(created, undefined, this.providers);
        newSession.approval_policy = this.defaultApprovalPolicy;
        newSession.reasoning_effort = validEffort(created.reasoning_effort) ?? initialEffort;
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
        reasoning_effort: initialEffort,
        status: 'idle',
        created_at: nowIso,
        updated_at: nowIso,
        messages: [],
        bindings: []
      };
    }

    this.workflowPickerOpen = false;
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
    this.composerDrafts.delete(sessionId);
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
      void this.refreshWorkspaceSnapshot(ws.id);
    } catch (error: unknown) {
      this.pushToast(`Failed to attach workspace: ${String(error)}`, 'error');
    }
  }

  setApprovalPolicy(policy: ApprovalPolicy) {
    const session = this.activeSession;
    if (!session) return;
    session.approval_policy = policy;
  }

  get activePermissionProfileName(): string | null {
    const session = this.activeSession;
    return session?.permission_profile ?? session?.permission_overrides?.profile_name ?? this.defaultPermissionProfile;
  }

  get activePermissionProfile(): PermissionProfile | null {
    const name = this.activePermissionProfileName;
    if (!name) return null;
    return this.permissionProfiles[name] ?? null;
  }

  async setSessionPermissions(
    sessionId: string,
    profileName: string | null,
    overrides?: PermissionOverride | null
  ) {
    const session = this.sessions.find((s) => s.id === sessionId);
    if (!session) return;
    if (!this.isDesktop) {
      session.permission_profile = profileName;
      if (overrides !== undefined) {
        session.permission_overrides = overrides
          ? {
              session_id: sessionId,
              profile_name: profileName,
              overrides,
              updated_at: new Date().toISOString()
            }
          : null;
      }
      return;
    }
    try {
      const res = await transport.updateSessionPermissions(sessionId, {
        profile_name: profileName,
        overrides: overrides === undefined ? (session.permission_overrides?.overrides ?? null) : overrides
      });
      session.permission_profile = res.profile_name;
      session.permission_overrides = res.overrides
        ? {
            session_id: sessionId,
            profile_name: res.profile_name,
            overrides: res.overrides,
            updated_at: res.updated_at ?? new Date().toISOString()
          }
        : null;
    } catch (error) {
      this.pushToast(`Could not update session permissions: ${String(error)}`, 'error');
    }
  }

  async clearSessionPermissions(sessionId: string) {
    const session = this.sessions.find((s) => s.id === sessionId);
    if (!session) return;
    if (this.isDesktop) {
      try {
        await transport.clearSessionPermissions(sessionId);
      } catch (error) {
        this.pushToast(`Could not clear session permissions: ${String(error)}`, 'error');
        return;
      }
    }
    session.permission_profile = null;
    session.permission_overrides = null;
  }

  async savePermissionProfiles(payload: {
    profiles?: Record<string, PermissionProfile>;
    delete?: string[];
    default_profile?: string | null;
  }) {
    if (!this.isDesktop) {
      if (payload.profiles) {
        this.permissionProfiles = { ...this.permissionProfiles, ...payload.profiles };
      }
      if (payload.default_profile !== undefined) {
        this.defaultPermissionProfile = payload.default_profile;
      }
      return;
    }
    try {
      const res = await transport.savePermissionProfiles(payload);
      this.permissionProfiles = res.profiles;
      this.defaultPermissionProfile = res.default_profile;
      this.pushToast('Saved permission profile settings.', 'success');
    } catch (error) {
      this.pushToast(`Could not save permission profiles: ${String(error)}`, 'error');
    }
  }

  async updateTimeouts(next: TimeoutsConfig) {
    this.timeouts = next;
    if (!this.isDesktop) return;
    try {
      this.timeouts = await transport.updateTimeouts(next);
      this.pushToast('Saved timeout deadlines.', 'success');
    } catch (error) {
      this.pushToast(`Could not save timeouts: ${String(error)}`, 'error');
    }
  }

  async saveToolLimits(next: ToolLimitsConfig) {
    this.toolLimits = next;
    if (!this.isDesktop) return;
    try {
      this.toolLimits = await transport.updateToolLimits(next);
      this.pushToast('Saved tool call limits.', 'success');
    } catch (error) {
      this.pushToast(`Could not save tool limits: ${String(error)}`, 'error');
    }
  }

  private applyDelegationEvent(ev: DaemonDelegationEvent) {
    const idx = this.delegations.findIndex((d) => d.id === ev.delegation.id);
    if (idx >= 0) {
      this.delegations[idx] = ev.delegation;
    } else {
      this.delegations = [ev.delegation, ...this.delegations];
    }
    if (ev.delegation.status === 'failed' || ev.delegation.status === 'timed_out') {
      const role = ev.delegation.role_name || ev.delegation.kind;
      void this.notifyDesktop(
        ev.delegation.status === 'timed_out' ? `Delegation timed out: ${role}` : `Delegation failed: ${role}`,
        ev.delegation.error_message || ev.delegation.partial_output || 'Background delegation stopped.'
      );
    }
  }

  private applyNotificationEvent(ev: DaemonNotificationEvent) {
    this.notifications = [ev, ...this.notifications].slice(0, 50);
    const tone: ToastNotice['tone'] =
      ev.severity === 'error'
        ? 'error'
        : ev.severity === 'warning'
          ? 'warning'
          : ev.kind === 'completion'
            ? 'success'
            : 'info';
    if (
      ev.kind === 'budget_warning' ||
      ev.kind === 'budget_exhausted' ||
      ev.kind === 'failure' ||
      ev.kind === 'completion'
    ) {
      this.pushToast(`${ev.title}: ${ev.body}`, tone);
    }
    if (ev.kind === 'budget_exhausted' || ev.kind === 'budget_warning') {
      if (ev.milestone_id && ev.milestone_id === this.selectedMilestoneId) {
        void this.loadMilestoneDetails(ev.milestone_id);
      }
    }
    void this.notifyDesktop(ev.title, ev.body, {
      alwaysNotify: ev.kind === 'budget_exhausted'
    });
  }

  async refreshDelegations(filter?: {
    parent_session_id?: string;
    milestone_id?: string;
    status?: string;
  }) {
    if (!this.isDesktop) return;
    try {
      this.delegations = await transport.listDelegations(filter);
    } catch {
      // Ignore transient refresh failures.
    }
  }

  async cancelDelegation(id: string) {
    if (!this.isDesktop) return;
    try {
      const { cancelled } = await transport.cancelDelegation(id);
      for (const item of cancelled) {
        const idx = this.delegations.findIndex((d) => d.id === item.id);
        if (idx >= 0) this.delegations[idx] = item;
      }
      this.pushToast(`Cancelled ${cancelled.length} delegation(s).`, 'info');
    } catch (error) {
      this.pushToast(`Could not cancel delegation: ${String(error)}`, 'error');
    }
  }

  async loadContinuationPolicy(sessionId: string): Promise<ContinuationPolicy | null> {
    if (!this.isDesktop) return this.sessionContinuations[sessionId] ?? null;
    try {
      const rec = await transport.getContinuationPolicy(sessionId);
      this.sessionContinuations = { ...this.sessionContinuations, [sessionId]: rec };
      return rec;
    } catch {
      return null;
    }
  }

  async updateContinuationPolicy(sessionId: string, policy: ContinuationPolicyInput) {
    if (!this.isDesktop) return;
    try {
      const updated = await transport.updateContinuationPolicy(sessionId, policy);
      this.sessionContinuations = { ...this.sessionContinuations, [sessionId]: updated };
      this.pushToast('Saved continuation policy.', 'success');
    } catch (error) {
      this.pushToast(`Could not save continuation policy: ${String(error)}`, 'error');
    }
  }

  async refreshMilestones(workspaceId?: string | null) {
    if (!this.isDesktop) return;
    try {
      this.milestones = await transport.listMilestones(workspaceId);
      if (!this.selectedMilestoneId && this.milestones.length > 0) {
        this.selectedMilestoneId = this.milestones[0].id;
      }
    } catch {
      // Keep previous milestones on transient failure.
    }
  }

  async createMilestone(payload: {
    workspace_id?: string | null;
    root_session_id?: string | null;
    title: string;
    budget?: MilestoneBudgetInput;
  }): Promise<MilestoneSummary | null> {
    if (!this.isDesktop) return null;
    try {
      const created = await transport.createMilestone(payload);
      this.milestones = [created, ...this.milestones];
      this.selectedMilestoneId = created.id;
      await this.loadMilestoneDetails(created.id);
      this.pushToast(`Created milestone "${created.title}".`, 'success');
      return created;
    } catch (error) {
      this.pushToast(`Could not create milestone: ${String(error)}`, 'error');
      return null;
    }
  }

  async loadMilestoneDetails(
    milestoneId: string,
    filter?: {
      provider_id?: string;
      model_id?: string;
      role_name?: string;
      stage?: string;
      attempt_status?: string;
      include_retries?: boolean;
    }
  ) {
    if (!this.isDesktop || !milestoneId) return;
    try {
      const [report, budget] = await Promise.all([
        transport.getMilestoneUsage(milestoneId, filter),
        transport.getMilestoneBudget(milestoneId).catch(() => null)
      ]);
      this.milestoneUsageReport = report;
      this.milestoneBudget = budget;
    } catch (error) {
      this.pushToast(`Could not load milestone telemetry: ${String(error)}`, 'error');
    }
  }

  async updateMilestoneBudget(milestoneId: string, budget: MilestoneBudgetInput) {
    if (!this.isDesktop) return;
    try {
      this.milestoneBudget = await transport.updateMilestoneBudget(milestoneId, budget);
      this.pushToast('Updated milestone budget.', 'success');
    } catch (error) {
      this.pushToast(`Could not update milestone budget: ${String(error)}`, 'error');
    }
  }

  async requestBudgetExtension(
    milestoneId: string,
    payload: {
      requested_add_tokens?: number | null;
      requested_add_cost_usd?: number | null;
      requested_add_elapsed_secs?: number | null;
      reason?: string | null;
    }
  ) {
    if (!this.isDesktop) return;
    try {
      await transport.requestBudgetExtension(milestoneId, payload);
      await this.loadMilestoneDetails(milestoneId);
      this.pushToast('Budget extension requested.', 'info');
    } catch (error) {
      this.pushToast(`Could not request budget extension: ${String(error)}`, 'error');
    }
  }

  async decideBudgetExtension(milestoneId: string, extensionId: string, approved: boolean) {
    if (!this.isDesktop) return;
    try {
      const res = await transport.decideBudgetExtension(milestoneId, extensionId, approved);
      if (res.budget) {
        this.milestoneBudget = res.budget;
      } else {
        await this.loadMilestoneDetails(milestoneId);
      }
      this.pushToast(
        approved ? 'Budget extension approved.' : 'Budget extension denied.',
        approved ? 'success' : 'info'
      );
    } catch (error) {
      this.pushToast(`Could not decide budget extension: ${String(error)}`, 'error');
    }
  }

  async selectModel(providerId: string, modelId: string, effort?: ReasoningEffort) {
    const session = this.activeSession;
    if (!session.id) return;

    const targetProvider = this.getProvider(providerId);
    if (this.policyProblem || !targetProvider || !this.getModel(providerId, modelId)) {
      this.pushToast(this.policyProblem || selectionError, 'warning');
      return false;
    }
    if (this.providerStatus(targetProvider) === 'PAUSED') {
      this.pauseAntigravity();
      return false;
    }
    if (!targetProvider.enabled) {
      this.pushToast(`${targetProvider.name} is disabled.`, 'warning');
      return;
    }

    try {
      await transport.updateSessionModel(session.id, providerId, modelId);
    } catch (error) {
      this.pushToast(`Could not save model: ${String(error)}`, 'error');
      return false;
    }
    return this.reflectModel(session.id, providerId, modelId, effort);
  }

  // Both the model picker and a confirmed team proposal already persisted the selection.
  reflectModel(sessionId: string, providerId: string, modelId: string, effort?: ReasoningEffort) {
    const session = this.sessions.find(s => s.id === sessionId);
    const targetProvider = this.getProvider(providerId);
    if (!session || !targetProvider || !concreteId(modelId) || !allowedProvider(targetProvider)) return false;
    const prevProvider = session.active_provider;
    const prevModel = session.active_model;
    const prevEffort = session.reasoning_effort;
    session.active_provider = providerId;
    session.active_model = modelId;
    const targetModel = this.getModel(providerId, modelId);
    if (effort) {
      session.reasoning_effort = effort;
    } else if (targetModel?.effort_levels && targetModel.effort_levels.length > 0) {
      if (!targetModel.effort_levels.includes(session.reasoning_effort)) {
        const provDefault = validEffort(targetProvider.default_effort);
        session.reasoning_effort =
          provDefault && targetModel.effort_levels.includes(provDefault)
            ? provDefault
            : closestEffort(session.reasoning_effort, targetModel.effort_levels);
      }
    }
    if (this.isDesktop && session.id && session.reasoning_effort !== prevEffort) {
      void transport.updateSessionEffort(session.id, session.reasoning_effort).catch(() => {});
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
    return true;
  }

  setReasoningEffort(effort: ReasoningEffort) {
    writePreferredEffort(effort);
    const session = this.activeSession;
    if (!session || !session.id) return;
    session.reasoning_effort = effort;
    if (this.isDesktop) {
      void transport.updateSessionEffort(session.id, effort).catch((error) => {
        this.pushToast(`Could not save reasoning effort: ${String(error)}`, 'error');
      });
    }
  }

  async consult(request: ConsultRequest, signal: AbortSignal) {
    try {
      const res = await transport.consult(request, signal);
      const {
        session,
        failure,
        message_id,
        decision,
        actual,
        answer,
        timeout_kind,
        timeout_source,
        partial_output,
        tool_limit_reached,
        stop_reason
      } = res;
      const reply = session.messages.find((m) => m.id === message_id);
      const existing = this.sessions.find((s) => s.id === session.id);
      this.sessions = [
        mapRustSession(session, existing, this.providers),
        ...this.sessions.filter((s) => s.id !== session.id)
      ];
      const usage = reply?.usage;
      if (usage && !this.usageEvents.some((u) => u.id === usage.id)) {
        this.usageEvents.unshift(usage);
        if (this.quotas.some(q => q.provider_id === usage.provider_id && q.provider_id === 'opencode-go')) void this.refreshQuotas('visible');
      }
      if (failure?.includes(ANTIGRAVITY_PAUSED)) this.pauseAntigravity();
      const effectiveStopReason = stop_reason ?? reply?.stop_reason ?? null;
      const isToolLimited = Boolean(
        tool_limit_reached ||
          reply?.tool_limit_reached ||
          effectiveStopReason === 'tool_round_limit_synthesized' ||
          effectiveStopReason === 'tool_round_limit'
      );
      if (failure || (!reply && !answer)) {
        if (timeout_kind) {
          throw new ConsultTimeoutError(failure || 'Consultation timed out', res);
        }
        if (isToolLimited) {
          throw new ConsultToolLimitError(failure || 'Tool call limit reached', {
            ...res,
            tool_limit_reached: true,
            stop_reason: effectiveStopReason
          });
        }
        throw new Error(failure || 'No answer returned');
      }
      return {
        text: reply?.content_md ?? answer ?? '',
        decision,
        actual,
        sessionId: session.id,
        timeout_kind: timeout_kind ?? null,
        timeout_source: timeout_source ?? null,
        partial_output: partial_output ?? null,
        tool_limit_reached: isToolLimited,
        stop_reason: effectiveStopReason
      };
    } catch (error) {
      if (error instanceof ConsultTimeoutError || error instanceof ConsultToolLimitError) {
        const p = error.payload;
        if (p.session) {
          const existing = this.sessions.find((s) => s.id === p.session!.id);
          this.sessions = [
            mapRustSession(p.session, existing, this.providers),
            ...this.sessions.filter((s) => s.id !== p.session!.id)
          ];
          const reply = p.message_id ? p.session.messages.find((m) => m.id === p.message_id) : undefined;
          const usage = reply?.usage;
          if (usage && !this.usageEvents.some((u) => u.id === usage.id)) {
            this.usageEvents.unshift(usage);
          }
        }
        throw error;
      }
      throw error;
    }
  }

  updateComposerDraft(sessionId: string, change: Partial<ComposerDraft>) {
    const draft = { text: '', attachments: [], ...this.composerDrafts.get(sessionId), ...change };
    if (draft.text || draft.attachments.length) this.composerDrafts.set(sessionId, draft);
    else this.composerDrafts.delete(sessionId);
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

    if (this.providerStatus(provider) === 'PAUSED') {
      this.pauseAntigravity();
      return;
    }
    if (!this.getModel(provider.id, session.active_model) || provider.id !== session.active_provider || model.model_id !== session.active_model) {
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

    if (this.policyProblem) {
      this.pushToast(this.policyProblem, 'warning');
      return false;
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
        approvalPolicy: session.approval_policy,
        reasoningEffort: session.reasoning_effort,
        userText: clean,
        attachments,
        permissionProfile: session.permission_profile ?? undefined,
        permissionOverrides: session.permission_overrides?.overrides ?? undefined,
        milestoneId: this.selectedMilestoneId || undefined
      });

      session.title = ack.session_title;
      const userMsg = mapRustMessage(ack.user_message);
      const assistantMsg = mapRustMessage(ack.assistant_message);
      assistantMsg.transport_kind = provider.transport;
      assistantMsg.reasoning_effort = model.supports_reasoning ? session.reasoning_effort : null;

      this.turnStartTimes.set(assistantMsg.id, started);
      session.messages.push(userMsg, assistantMsg);
      session.updated_at = userMsg.created_at;
      this.pendingTurns.delete(session.id);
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

  private dismissApprovals(sessionId: string) {
    if (!this.loadingApprovals && !this.toolApprovals.some(p => p.session_id === sessionId)) return;
    this.toolApprovals = this.toolApprovals.filter(p => p.session_id !== sessionId);
    // A GET started before cancellation may still include this turn.
    void this.refreshApprovals();
  }

  private async refreshApprovals() {
    const revision = ++this.approvalRevision;
    this.loadingApprovals = true;
    try {
      const pending = await transport.pendingApprovals();
      if (revision === this.approvalRevision) this.toolApprovals = pending;
    } catch {
      if (revision === this.approvalRevision && !this.disposed) this.scheduleSync(3000);
    } finally {
      if (revision === this.approvalRevision) this.loadingApprovals = false;
    }
  }

  async answerApproval(request: ToolApproval, decision: ToolDecision) {
    try {
      await transport.answerApproval(request, decision);
      this.toolApprovals = this.toolApprovals.filter(p => p.id !== request.id);
    } catch (error) {
      this.pushToast(String(error), 'error');
    } finally {
      void this.refreshApprovals();
    }
  }

  async clearApprovals() {
    try {
      await transport.clearApprovals(this.activeSession.id);
      this.pushToast('Cleared saved approvals for this chat.', 'success');
    } catch (error) {
      this.pushToast(String(error), 'error');
    }
  }

  stopActiveTurn() {
    const run = this.getSessionBlockingWorkflowRun(this.activeSessionId);
    if (run) return this.abortWorkflow(run.id);
    this.cancelTurn();
  }

  cancelTurn(sessionId = this.activeSessionId) {
    const controller = this.activeControllers.get(sessionId);
    if (controller) {
      controller.cancel();
      this.activeControllers.delete(sessionId);
    }
    if (this.isDesktop) {
      void transport.cancelDesktopTurn(sessionId)
        .then(() => this.dismissApprovals(sessionId))
        .catch(() => this.scheduleSync());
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
        if (event.code === 'tool_limit_reached' || event.code === 'tool_round_limit_synthesized' || event.code === 'tool_round_limit') {
          msg.tool_limit_reached = true;
        }
        break;
      }

      case 'turn_complete': {
        for (const inv of msg.tool_invocations) if (inv.status === 'running') inv.status = 'error';
        msg.stop_reason = event.stop_reason;
        if (event.stop_reason === 'tool_round_limit_synthesized' || event.stop_reason === 'tool_round_limit') {
          msg.tool_limit_reached = true;
        }
        if (this.quotas.some(q => q.provider_id === provider.id && q.provider_id === 'opencode-go')) {
          void this.refreshQuotas('visible');
        }
        this.turnStartTimes.delete(msg.id);
        const isIsolated = this.isolatedTurnMessageIds.delete(msg.id);
        // A cancelled turn can finish after the next message was sent.
        if (this.pendingTurns.has(session.id) || session.messages.at(-1)?.id !== msg.id) break;
        session.status = 'idle';
        session.updated_at = nowIso;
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
        void this.notifyDesktop('Turn completed', session.title || 'Assistant response ready');
        break;
      }

      case 'turn_error': {
        for (const inv of msg.tool_invocations) if (inv.status === 'running') inv.status = 'error';
        msg.warnings.push({ code: event.code, message: event.message });
        const inferredTimeoutKind =
          event.timeout_kind ??
          (event.code.includes('inactivity_timeout')
            ? 'inactivity'
            : event.code.includes('total_timeout')
              ? 'total'
              : null);
        if (inferredTimeoutKind) {
          msg.timeout_kind = inferredTimeoutKind;
        }
        if (event.timeout_source) {
          msg.timeout_source = event.timeout_source;
        }
        if (event.partial_output && !msg.content_md) {
          msg.content_md = event.partial_output;
        }
        msg.stop_reason = inferredTimeoutKind
          ? 'timeout'
          : event.code === 'tool_round_limit' || event.code === 'tool_limit_reached'
            ? 'tool_round_limit'
            : 'error';
        if (event.code === 'tool_round_limit' || event.code === 'tool_limit_reached') {
          msg.tool_limit_reached = true;
        }
        this.turnStartTimes.delete(msg.id);
        this.isolatedTurnMessageIds.delete(msg.id);
        if (this.pendingTurns.has(session.id) || session.messages.at(-1)?.id !== msg.id) break;
        session.status = 'error';
        session.updated_at = nowIso;
        this.activeControllers.delete(session.id);
        if (!event.message.includes(ANTIGRAVITY_PAUSED)) this.pushToast(event.message, 'error');
        void this.notifyDesktop(
          inferredTimeoutKind ? `Turn timed out (${inferredTimeoutKind})` : 'Turn failed',
          event.message
        );
        break;
      }
    }
  }

  inspectSubagent(invocationId: string) {
    this.selectedSubagentId = invocationId;
    this.rightDrawerTab = 'subagents';
    this.rightDrawerOpen = true;
  }

  inspectingWorkspaceId = $state<string | null>(null);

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
    if (this.rightDrawerOpen && this.rightDrawerTab === 'memory' && this.activeWorkspace) {
      void this.refreshWorkspaceSnapshot(this.activeWorkspace.id);
    }
  }

  private applyWorkspaceSnapshot(ws: Workspace, snap: WorkspaceSnapshot) {
    if (snap.code_index) ws.code_index = snap.code_index;
    ws.branch = snap.branch;
    ws.git_changes = snap.git_changes;
    ws.indexed_files = snap.files;
    ws.wiki_pages = snap.wiki_pages;
    ws.instructions = snap.instructions?.filter(allowedInstruction);
    ws.memory_sha256 = snap.memory_sha256;
    const indexPage = snap.wiki_pages.find((p) => p.slug === 'index');
    const logPage = snap.wiki_pages.find((p) => p.slug === 'log');
    if (indexPage) ws.project_md = indexPage.content;
    if (logPage) ws.memory_md = logPage.content;
  }

  async refreshWorkspaceSnapshot(workspaceId: string) {
    const ws = this.getWorkspace(workspaceId);
    if (!ws || !this.isDesktop) return;
    this.inspectingWorkspaceId = workspaceId;
    try {
      const snap = await transport.inspectWorkspace(workspaceId);
      if (snap) {
        this.applyWorkspaceSnapshot(ws, snap);
      }
    } catch {
      // Keep last known snapshot on transient error.
    } finally {
      if (this.inspectingWorkspaceId === workspaceId) {
        this.inspectingWorkspaceId = null;
      }
    }
  }

  async saveWikiPage(workspaceId: string, slug: string, content: string): Promise<boolean> {
    const ws = this.getWorkspace(workspaceId);
    if (!ws) return false;
    const cleanSlug = slug
      .trim()
      .toLowerCase()
      .replace(/\.md$/i, '')
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '');
    if (!cleanSlug) {
      this.pushToast('Enter a valid wiki page name.', 'warning');
      return false;
    }
    if (this.isDesktop) {
      try {
        const snap = await transport.saveWikiPage(workspaceId, cleanSlug, content);
        if (snap) {
          this.applyWorkspaceSnapshot(ws, snap);
        }
        this.pushToast(`Saved .cockpit/wiki/${cleanSlug}.md`, 'success');
        return true;
      } catch (error: unknown) {
        this.pushToast(String(error), 'error');
        return false;
      }
    }
    const existingPages: WikiPage[] = ws.wiki_pages ?? [
      { slug: 'index', title: 'Index', rel_path: '.cockpit/wiki/index.md', content: ws.project_md, bytes: ws.project_md.length, exists_on_disk: Boolean(ws.project_md) },
      { slug: 'log', title: 'Log', rel_path: '.cockpit/wiki/log.md', content: ws.memory_md, bytes: ws.memory_md.length, exists_on_disk: Boolean(ws.memory_md) }
    ];
    const bytes = new TextEncoder().encode(content).length;
    const idx = existingPages.findIndex((p) => p.slug === cleanSlug);
    const updatedPage: WikiPage = {
      slug: cleanSlug,
      title: cleanSlug === 'index' ? 'Index' : cleanSlug === 'log' ? 'Log' : cleanSlug,
      rel_path: `.cockpit/wiki/${cleanSlug}.md`,
      content,
      bytes,
      exists_on_disk: true
    };
    ws.wiki_pages =
      idx >= 0
        ? existingPages.map((p, i) => (i === idx ? updatedPage : p))
        : [...existingPages, updatedPage];
    ws.memory_sha256 = quickHashHex(ws.wiki_pages.map((p) => `${p.slug}:${p.content}`).join('\n'));
    this.pushToast(`Saved .cockpit/wiki/${cleanSlug}.md`, 'success');
    return true;
  }

  async deleteWikiPage(workspaceId: string, slug: string) {
    const ws = this.getWorkspace(workspaceId);
    if (!ws) return;
    if (this.isDesktop) {
      try {
        const snap = await transport.deleteWikiPage(workspaceId, slug);
        if (snap) {
          this.applyWorkspaceSnapshot(ws, snap);
        }
        this.pushToast(`Deleted .cockpit/wiki/${slug}.md`, 'info');
      } catch (error: unknown) {
        this.pushToast(String(error), 'error');
      }
      return;
    }
    ws.wiki_pages = (ws.wiki_pages ?? []).filter((p) => p.slug !== slug);
  }

  async saveGlobalInstruction(
    filename: 'AGENTS.md',
    content: string,
    workspaceId?: string | null
  ): Promise<boolean> {
    if (filename !== 'AGENTS.md') return false;
    if (this.isDesktop) {
      try {
        const docs = await transport.saveGlobalInstruction(filename, content, workspaceId);
        const ws = workspaceId ? this.getWorkspace(workspaceId) : this.activeWorkspace;
        if (ws && docs) {
          ws.instructions = docs.filter(allowedInstruction);
        }
        this.pushToast(`Saved global ~/.config/cockpit/${filename}`, 'success');
        return true;
      } catch (error: unknown) {
        this.pushToast(String(error), 'error');
        return false;
      }
    }
    const ws = workspaceId ? this.getWorkspace(workspaceId) : this.activeWorkspace;
    if (ws) {
      const existing: InstructionDoc[] = ws.instructions ?? [];
      const doc: InstructionDoc = {
        scope: 'global',
        label: `Global ${filename}`,
        path: `~/.config/cockpit/${filename}`,
        content,
        bytes: new TextEncoder().encode(content).length,
        editable: true
      };
      ws.instructions = [doc, ...existing.filter((d) => d.label !== doc.label)];
    }
    this.pushToast(`Saved global ${filename}`, 'success');
    return true;
  }

  saveWorkspaceMemory(workspaceId: string, projectMd: string, memoryMd: string) {
    void this.saveWikiPage(workspaceId, 'index', projectMd);
    void this.saveWikiPage(workspaceId, 'log', memoryMd);
  }

  compactWorkspaceMemory(workspaceId: string) {
    const ws = this.getWorkspace(workspaceId);
    if (!ws) return;
    const logPage = ws.wiki_pages?.find((p) => p.slug === 'log');
    const source = logPage?.content ?? ws.memory_md;
    const lines = source.split('\n').filter((l) => l.trim().length > 0);
    const compacted = lines.slice(-12).join('\n');
    void this.saveWikiPage(workspaceId, 'log', compacted);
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

    const preferredProv = this.preferredProvider();
    const defaultProviderId = preferredProv?.id ?? '';
    const defaultModelId = preferredProv?.models[0]?.model_id ?? '';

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
      branch: '',
      default_provider: defaultProviderId,
      default_model: defaultModelId,
      project_md: '',
      memory_md: '',
      memory_sha256: '',
      git_changes: [],
      indexed_files: [],
      created_at: nowIso,
      last_opened_at: nowIso
    };
    this.workspaces = [ws, ...this.workspaces.filter((w) => w.id !== ws.id)];
    this.expandedProjects = { ...this.expandedProjects, [ws.id]: true };
    await this.createSession('work', ws.id);
    void this.refreshWorkspaceSnapshot(ws.id);
  }

  chatGptPending = $state<'login' | 'logout' | null>(null);

  get canManageChatGpt() {
    return this.isDesktop && (this.daemonMode === 'local_spawned' || this.daemonMode === 'local_attached')
      && this.liveProviderIds.includes('chatgpt') && this.getProvider('chatgpt')?.transport === 'chatgpt_plan';
  }

  async chatGptAccount(action: 'login' | 'logout' | 'usage') {
    if (!this.canManageChatGpt) return;
    if (action === 'usage') return invoke<void>('chatgpt_account', { action });
    if (this.chatGptPending || !this.getProvider('chatgpt')?.enabled) return;
    this.chatGptPending = action;
    try {
      await invoke<void>('chatgpt_account', { action });
    } finally {
      // Local sign-out can succeed even when remote revocation fails.
      try {
        await this.checkProviderHealth('chatgpt');
      } finally {
        this.chatGptPending = null;
      }
    }
  }

  private localCli(p: ProviderProfile) {
    if (!this.isDesktop || !this.daemonMode?.startsWith('local_') || !/Windows/i.test(navigator.userAgent)
        || this.policyProblem || !allowedProvider(p) || !this.liveProviderIds.includes(p.id) || !p.enabled) return;
    if (p.id === 'ollama' && p.transport === 'openai_compat'
        && /^http:\/\/(localhost|127\.0\.0\.1):11434\/v1\/?$/.test(p.base_url ?? '')) return 'ollama';
    const binaries: Record<string, string> = {
      agy_acp: 'agy', agy_cli: 'agy', codex_cli: 'codex', opencode_cli: 'opencode'
    };
    const binary = binaries[p.transport];
    if (binary && (!p.binary || p.binary === binary)) return p.transport;
  }

  canInstallCli(p: ProviderProfile) {
    const cli = this.localCli(p);
    return !!cli && !p.health.reachable && (cli === 'ollama' || /^(agy )?binary not found/i.test(p.health.message ?? ''));
  }

  canLoginCli(p: ProviderProfile) {
    const cli = this.localCli(p);
    return !!cli && cli !== 'ollama' && !this.canInstallCli(p);
  }

  async loginCli(p: ProviderProfile) {
    if (!this.canLoginCli(p)) return;
    await invoke('login_cli', { transport: p.transport });
    await this.checkProviderHealth(p.id);
    if (p.transport === 'codex_cli') void this.refreshQuotas();
  }

  async installCli(p: ProviderProfile) {
    if (!this.canInstallCli(p) || this.installingProviderId) return;
    this.installingProviderId = p.id;
    try {
      await invoke('install_cli', { transport: this.localCli(p) });
      await this.checkProviderHealth(p.id);
    } finally {
      this.installingProviderId = null;
    }
  }

  async startGrokOAuth(providerId: string) {
    if (this.grokOAuthBusy) return;
    this.dismissGrokOAuth();
    const generation = this.grokOAuthGeneration;
    this.grokOAuthBusy = true;
    this.grokOAuthProviderId = providerId;
    try {
      const status = await transport.startGrokOAuth(providerId);
      await this.updateGrokOAuth(providerId, generation, status);
    } catch (error) {
      if (generation === this.grokOAuthGeneration) this.failGrokOAuth(error);
    } finally {
      if (generation === this.grokOAuthGeneration) this.grokOAuthBusy = false;
    }
  }

  private async updateGrokOAuth(providerId: string, generation: number, status: GrokOAuthFlowStatus) {
    if (generation !== this.grokOAuthGeneration) return;
    if (status.state === 'idle') {
      this.failGrokOAuth(new Error('The Grok sign-in session ended. Start again.'));
      return;
    }
    this.grokOAuth = status;
    if (status.state === 'pending') {
      if (status.expires_at_ms !== null && Date.now() > status.expires_at_ms + 5000) {
        this.failGrokOAuth(new Error('The Grok sign-in code expired. Start again.'));
        return;
      }
      this.grokOAuthPoll = setTimeout(async () => {
        try {
          const next = await transport.getGrokOAuthStatus(providerId);
          await this.updateGrokOAuth(providerId, generation, next);
        } catch (error) {
          if (generation === this.grokOAuthGeneration) this.failGrokOAuth(error);
        }
      }, 2000);
    } else if (status.state === 'succeeded') {
      this.grokOAuthBusy = true;
      try {
        await this.refreshGrokHealth(providerId);
        void this.refreshQuotas();
      } finally {
        if (generation === this.grokOAuthGeneration) this.grokOAuthBusy = false;
      }
    }
  }

  private failGrokOAuth(error: unknown) {
    this.grokOAuth = {
      state: 'failed',
      verification_uri: null,
      verification_uri_complete: null,
      user_code: null,
      expires_at_ms: null,
      error: error instanceof Error ? error.message : 'Could not reach Grok sign-in.'
    };
  }

  dismissGrokOAuth() {
    this.grokOAuthGeneration++;
    clearTimeout(this.grokOAuthPoll);
    this.grokOAuthPoll = undefined;
    this.grokOAuth = null;
    this.grokOAuthProviderId = null;
  }

  async logoutGrokOAuth(providerId: string) {
    if (this.grokOAuthBusy) return;
    this.dismissGrokOAuth();
    this.grokOAuthBusy = true;
    try {
      await transport.logoutGrokOAuth(providerId);
      await this.refreshGrokHealth(providerId);
      void this.refreshQuotas();
    } catch (error) {
      this.pushToast(error instanceof Error ? error.message : 'Could not sign out of Grok.', 'error');
    } finally {
      this.grokOAuthBusy = false;
    }
  }

  async saveGrokApiKey(providerId: string, key: string): Promise<boolean> {
    if (this.apiKeySaving || !key.trim()) return false;
    this.apiKeySaving = true;
    try {
      const health = await transport.saveGrokApiKey(providerId, key);
      const provider = this.getProvider(providerId);
      if (provider) provider.health = health;
      await this.refreshGrokHealth(providerId);
      return true;
    } catch {
      this.pushToast('Could not save the Grok API key.', 'error');
      return false;
    } finally {
      this.apiKeySaving = false;
    }
  }

  async clearGrokApiKey(providerId: string) {
    if (this.apiKeySaving) return;
    this.apiKeySaving = true;
    try {
      await transport.clearGrokApiKey(providerId);
      const provider = this.getProvider(providerId);
      if (provider) provider.api_key_file = undefined;
      await this.refreshGrokHealth(providerId);
    } catch {
      this.pushToast('Could not clear the Grok API key.', 'error');
    } finally {
      this.apiKeySaving = false;
    }
  }

  private async refreshGrokHealth(providerId: string) {
    try {
      await this.checkProviderHealth(providerId);
    } catch {
      this.pushToast('Could not refresh Grok health and models.', 'warning');
    }
  }

  async checkProviderHealth(providerId: string) {
    const provider = this.getProvider(providerId);
    if (this.policyProblem || !provider || !provider.enabled || !allowedProvider(provider)) return;
    this.providerVersion++;
    this.checkingProviderId = providerId;
    try {
      const result = await transport.checkProviderHealth(provider);
      provider.health = result;
      provider.models = [];
      if (result.reachable && !(provider.transport === 'chatgpt_plan' && !result.authenticated)) {
        const models = await transport.refreshProviderModels(providerId);
        if (models) {
          const filtered = this.modelCatalog.filter(provider.id, models, provider.model_catalog ?? []);
          provider.model_catalog = filtered.catalog;
          provider.models = provider.transport === 'chatgpt_plan'
            ? filtered.models.map(m => ({ ...m, supports_attachments: false }))
            : filtered.models;
        }
      }
      const status = this.providerStatus(provider);
      if (status === 'PAUSED') {
        this.pauseAntigravity();
        return;
      }
      this.pushToast(provider.name + ' · ' + status, status === 'READY' ? 'success' : 'warning');
    } catch (error) {
      provider.health = { ...provider.health, reachable: false, authenticated: null, message: String(error) };
      provider.models = [];
      throw error;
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
    patch: Partial<
      Pick<
        ProviderProfile,
        | 'name'
        | 'enabled'
        | 'transport'
        | 'billing_mode'
        | 'binary'
        | 'base_url'
        | 'api_key_env'
        | 'api_key_file'
        | 'default_effort'
        | 'model_catalog'
        | 'credits_balance_usd'
        | 'input_price_per_mtok'
        | 'output_price_per_mtok'
        | 'timeouts'
        | 'tool_limits'
      >
    >
  ) {
    const provider = this.getProvider(providerId);
    if (!provider) return;
    if (this.policyProblem || !allowedConfig({ ...provider, ...patch })) {
      this.pushToast(this.policyProblem || selectionError, 'warning');
      return;
    }
    this.providerVersion++;
    await transport.updateProviderConfig(providerId, {
      display_name: patch.name,
      enabled: patch.enabled,
      transport: patch.transport,
      billing_mode: patch.billing_mode,
      binary: patch.binary,
      base_url: patch.base_url,
      api_key_env: patch.api_key_env,
      api_key_file: patch.api_key_file,
      default_effort: 'default_effort' in patch ? (patch.default_effort ?? '') : undefined,
      model_catalog: patch.model_catalog,
      credits_balance_usd: patch.credits_balance_usd,
      input_price_per_mtok: patch.input_price_per_mtok,
      output_price_per_mtok: patch.output_price_per_mtok,
      timeouts: patch.timeouts,
      tool_limits: patch.tool_limits
    });
    // A rejected worker-side binary, endpoint or catalog must not leak into the settings preview.
    Object.assign(provider, patch);

    // Keep the local quota entry in sync after the worker accepts the change.
    const quota = this.quotas.find((q) => q.provider_id === providerId);
    if (quota) {
      if (patch.name) quota.provider_name = patch.name;
      if (patch.billing_mode) quota.billing_mode = patch.billing_mode;
      if (patch.credits_balance_usd !== undefined && quota.source !== 'openrouter credits') {
        quota.credits_total_usd = patch.credits_balance_usd;
        quota.credits_remaining_usd = patch.credits_balance_usd;
      }
    }
    if (this.isDesktop && provider.enabled) {
      await this.checkProviderHealth(providerId);
    }
  }

  async addProvider(input: {
    id: string;
    name: string;
    transport: string;
    billing_mode: BillingMode;
    binary?: string;
    base_url?: string;
    api_key_env?: string;
    api_key_file?: string;
    model_catalog?: string[];
    credits_balance_usd?: number | null;
    input_price_per_mtok?: number | null;
    output_price_per_mtok?: number | null;
    timeouts?: DeadlineConfig | null;
  }): Promise<boolean> {
    const slug = input.id
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '');
    if (!slug) {
      this.pushToast('Enter a valid provider ID.', 'warning');
      return false;
    }
    if (this.providers.some((p) => p.id === slug)) {
      this.pushToast(`Provider "${slug}" already exists.`, 'warning');
      return false;
    }
    if (this.policyProblem || !allowedConfig({ ...input, id: slug })) {
      this.pushToast(this.policyProblem || selectionError, 'warning');
      return false;
    }
    const cleanName = input.name.trim() || slug;
    const isHttp = input.transport === 'openai_compat';
    const cleanModels = (input.model_catalog ?? []).map((m) => m.trim()).filter(Boolean);
    const accents: Array<ProviderProfile['accent']> = ['gemini', 'codex', 'opencode', 'ollama', 'grok'];
    const nowIso = new Date().toISOString();

    const newProvider: ProviderProfile = {
      id: slug,
      name: cleanName,
      enabled: true,
      is_builtin: false,
      accent: accents[this.providers.length % accents.length],
      transport: input.transport,
      billing_mode: input.billing_mode,
      binary: isHttp ? undefined : input.binary?.trim() || undefined,
      base_url: isHttp ? input.base_url?.trim() || undefined : undefined,
      api_key_env: isHttp ? input.api_key_env?.trim() || undefined : undefined,
      api_key_file: isHttp ? input.api_key_file?.trim() || undefined : undefined,
      model_catalog: cleanModels,
      credits_balance_usd: input.credits_balance_usd ?? null,
      input_price_per_mtok: input.input_price_per_mtok ?? null,
      output_price_per_mtok: input.output_price_per_mtok ?? null,
      timeouts: input.timeouts ?? null,
      capabilities: {
        supports_resume: !isHttp,
        supports_streaming: true,
        supports_native_tools: !isHttp,
        supports_mcp_injection: !isHttp,
        supports_attachments: true,
        supports_tool_disable: true,
        supports_readonly_sandbox: !isHttp,
        usage_granularity: 'exact_tokens'
      },
      health: {
        reachable: false,
        authenticated: null,
        version: null,
        message: 'Not checked yet',
        checked_at: nowIso
      },
      models: cleanModels.map((mid) => ({
        provider_id: slug,
        model_id: mid,
        display_name: mid,
        context_window: null,
        supports_reasoning: false,
        supports_attachments: true
      }))
    };

    try {
      await transport.updateProviderConfig(slug, {
        display_name: cleanName,
        enabled: true,
        transport: newProvider.transport,
        billing_mode: newProvider.billing_mode,
        binary: newProvider.binary,
        base_url: newProvider.base_url,
        api_key_env: newProvider.api_key_env,
        api_key_file: newProvider.api_key_file,
        model_catalog: cleanModels,
        credits_balance_usd: newProvider.credits_balance_usd,
        input_price_per_mtok: newProvider.input_price_per_mtok,
        output_price_per_mtok: newProvider.output_price_per_mtok,
        timeouts: newProvider.timeouts
      });
    } catch (error: unknown) {
      this.pushToast(`Could not save provider: ${String(error)}`, 'error');
      return false;
    }

    this.providerVersion++;
    this.providers = [...this.providers, newProvider];
    this.liveProviderIds = [...this.liveProviderIds, slug];
    this.quotas = [
      ...this.quotas,
      {
        provider_id: slug,
        provider_name: cleanName,
        billing_mode: newProvider.billing_mode,
        status: newProvider.credits_balance_usd !== null ? 'partial' : 'unavailable',
        source: newProvider.billing_mode === 'payg' ? 'payg' : newProvider.transport,
        windows: [
          { kind: 'five_hour', label: '5h', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
          { kind: 'weekly', label: 'Weekly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
          { kind: 'monthly', label: 'Monthly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null }
        ],
        spend_usd: null,
        credits_remaining_usd: newProvider.credits_balance_usd ?? null,
        credits_total_usd: newProvider.credits_balance_usd ?? null,
        checked_at: nowIso,
        note: null
      }
    ];

    this.pushToast(`Added provider ${cleanName}.`, 'success');
    if (this.isDesktop) {
      await this.checkProviderHealth(slug);
      await this.refreshQuotas();
    }
    return true;
  }

  async removeProvider(providerId: string) {
    const provider = this.getProvider(providerId);
    if (!provider || provider.is_builtin) return;
    try {
      await transport.removeProvider(providerId);
    } catch (error: unknown) {
      this.pushToast(`Could not remove provider: ${String(error)}`, 'error');
      return;
    }
    this.providerVersion++;
    this.providers = this.providers.filter((p) => p.id !== providerId);
    this.liveProviderIds = this.liveProviderIds.filter(id => id !== providerId);
    this.quotas = this.quotas.filter((q) => q.provider_id !== providerId);
    const fallback = this.preferredProvider();
    for (const s of this.sessions) {
      if (s.active_provider === providerId) {
        s.active_provider = fallback?.id ?? '';
        s.active_model = fallback?.models[0]?.model_id ?? '';
      }
    }
    this.pushToast(`Removed provider ${provider.name}.`, 'info');
  }

  // Combine only the limits display. Keep the two logins, catalogs and usage
  // events independent, and never add percentages or copy quota data.
  limitSummaries(sinceMs?: number) {
    const chat = this.getProvider('chatgpt');
    const codex = this.getProvider('codex');
    const combined = chat?.transport === 'chatgpt_plan' && chat.enabled && chat.health.authenticated
      && codex?.transport === 'codex_cli' && codex.enabled && codex.health.authenticated
      && codex.billing_mode === 'subscription' && chat.billing_mode === 'subscription';
    return this.providers.filter(p => p.enabled && !(combined && p.id === 'chatgpt')).map(provider => {
      const summary = this.getProviderUsageSummary(provider.id, sinceMs);
      const includeChat = !!combined && provider.id === 'codex';
      if (includeChat) {
        const direct = this.getProviderUsageSummary('chatgpt', sinceMs);
        summary.turns += direct.turns;
        summary.totalTokens += direct.totalTokens;
      }
      return {
        provider, summary,
        showChatGptUsage: includeChat || provider.transport === 'chatgpt_plan'
      };
    });
  }

  /**
   * Computes live turn/token usage plus PAYG spend & remaining credits for a provider.
   * For PAYG API-key providers: prefers live billing API data (e.g. OpenRouter /credits),
   * and falls back to token-rate spend tracking against the user's configured credit balance.
   */
  getProviderUsageSummary(
    providerId: string,
    sinceMs?: number
  ): {
    billingMode: BillingMode;
    turns: number;
    inputTokens: number;
    outputTokens: number;
    cacheReadTokens: number;
    totalTokens: number;
    cacheRate: number | null;
    estimatedSpendUsd: number | null;
    spendUsd: number | null;
    creditsRemainingUsd: number | null;
    creditsTotalUsd: number | null;
    remainingPercent: number | null;
    isLiveCredits: boolean;
    quota: ProviderQuota | undefined;
  } {
    const provider = this.getProvider(providerId);
    const quota = this.quotas.find((q) => q.provider_id === providerId);
    const billingMode: BillingMode =
      provider?.billing_mode ?? quota?.billing_mode ?? 'subscription';

    let turns = 0;
    let inputTokens = 0;
    let outputTokens = 0;
    let cacheReadTokens = 0;
    let allInput = 0;
    let allOutput = 0;

    for (const ev of this.usageEvents) {
      if (ev.provider_id !== providerId) continue;
      allInput += ev.input_tokens ?? 0;
      allOutput += ev.output_tokens ?? 0;
      if (sinceMs !== undefined && new Date(ev.created_at).getTime() < sinceMs) continue;
      turns += 1;
      inputTokens += ev.input_tokens ?? 0;
      outputTokens += ev.output_tokens ?? 0;
      cacheReadTokens += ev.cache_read_tokens ?? 0;
    }

    const totalTokens = inputTokens + outputTokens;
    const cacheRate = computeCacheHitRate(inputTokens > 0 ? inputTokens : null, cacheReadTokens > 0 ? cacheReadTokens : null);

    const inRate = provider?.input_price_per_mtok ?? null;
    const outRate = provider?.output_price_per_mtok ?? null;
    const estimatedSpendUsd =
      inRate !== null || outRate !== null
        ? (inputTokens / 1_000_000) * (inRate ?? 0) + (outputTokens / 1_000_000) * (outRate ?? 0)
        : null;

    const isLiveCredits =
      quota?.spend_usd != null || (quota?.source !== 'payg' && quota?.credits_remaining_usd != null);
    const spendUsd = isLiveCredits ? (quota?.spend_usd ?? null) : estimatedSpendUsd;
    const creditsTotalUsd =
      isLiveCredits
        ? (quota?.credits_total_usd ?? null)
        : (provider?.credits_balance_usd ?? quota?.credits_total_usd ?? null);
    const creditsRemainingUsd = isLiveCredits
      ? (quota?.credits_remaining_usd ?? null)
      : creditsTotalUsd !== null
        ? Math.max(0, creditsTotalUsd - (allInput * (inRate ?? 0) + allOutput * (outRate ?? 0)) / 1_000_000)
        : null;
    const remainingPercent =
      creditsTotalUsd !== null && creditsTotalUsd > 0 && creditsRemainingUsd !== null
        ? Math.min(100, Math.max(0, (creditsRemainingUsd / creditsTotalUsd) * 100))
        : null;

    return {
      billingMode,
      turns,
      inputTokens,
      outputTokens,
      cacheReadTokens,
      totalTokens,
      cacheRate,
      estimatedSpendUsd,
      spendUsd,
      creditsRemainingUsd,
      creditsTotalUsd,
      remainingPercent,
      isLiveCredits,
      quota
    };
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

  openWorkflowRuns(runId?: string) {
    this.usagePopoverOpen = false;
    this.workflowPickerOpen = false;
    this.modelPickerOpen = false;
    this.selectedRunId = runId ?? null;
    this.activeView = 'runs';
  }

  private async reconcileActiveRuns(page: RunSummaryPage, before: Map<string, WorkflowRun>, epoch: number) {
    const seen = new Set<string>();
    const cursors = new Set<string>();
    const priority = new Set([this.selectedRunId, this.activeWorkflowRun?.id]);
    try {
      // A run missing from page one may have finished while offline. Resolve
      // foreground rows directly rather than making Stop wait for all pages.
      for (const id of priority) {
        const old = id && before.get(id);
        if (old && !isFinalRun(old) && !page.runs.some(row => row.id === id)) {
          void this.loadWorkflowRun(old.id);
        }
      }
      while (true) {
        this.mergeSummaries(page.runs, before);
        if (cursors.size) this.loadActiveDetail();
        for (const row of page.runs) seen.add(row.id);
        if (!page.next_cursor) break;
        if (cursors.has(page.next_cursor)) throw new Error('Repeated active run cursor');
        cursors.add(page.next_cursor);
        page = await transport.runSummaries(true, page.next_cursor);
        if (epoch !== this.snapshotEpoch || this.disposed) return;
      }
    } catch (error) {
      if (epoch !== this.snapshotEpoch || this.disposed) return;
      // An incomplete list is not evidence of a deletion.
      this.activeRunsError = String(error);
      this.scheduleSync(5000);
      return;
    }
    // Only the complete active snapshot can retire untouched rows. A missed
    // Stop on the selected row requires an authoritative terminal detail.
    const selected = this.selectedRunId;
    const active = this.activeWorkflowRun?.id;
    this.workflowRuns = this.workflowRuns.filter(run => {
      if (seen.has(run.id) || isFinalRun(run) || before.get(run.id) !== run) return true;
      if (run.id !== selected && run.id !== active) return false;
      if (!priority.has(run.id)) void this.loadWorkflowRun(run.id);
      return true;
    });
  }

  private mergeSummaries(rows: RunSummary[], before: Map<string, WorkflowRun>) {
    const merged = new Map(this.workflowRuns.map(run => [run.id, run]));
    let changed = false;
    for (const row of rows) {
      const old = merged.get(row.id);
      if (!old && before.has(row.id)) continue; // Deleted while loading.
      if (old && ((old.revision ?? 0) >= row.revision || (isFinalRun(old) && row.status !== old.status))) continue;
      // Keep a mounted editor while revalidating the same review step. The
      // form validates the exact gate ID, revision and payload on arrival.
      const reviewing = old?.status === 'awaiting_decision' && row.status === old.status &&
        old.current_step_idx === row.current_step_idx;
      const shell = reviewing ? old : { steps: [], user_goal: '', approved_plan_md: null,
        definition_json: '{}', definition_sha256: '' };
      merged.set(row.id, { ...shell, ...row, summary_only: true });
      changed = true;
    }
    if (changed) this.workflowRuns = [...merged.values()];
  }

  private loadActiveDetail() {
    const active = this.activeWorkflowRun;
    if (active?.summary_only) void this.loadWorkflowRun(active.id);
    const selected = this.workflowRuns.find(r => r.id === this.selectedRunId);
    if (selected?.summary_only && selected.id !== active?.id) void this.loadWorkflowRun(selected.id);
  }

  loadWorkflowRun(id: string): Promise<boolean> {
    const existing = this.runDetails.get(id);
    const before = this.workflowRuns.find(r => r.id === id);
    if (existing && existing.revision === before?.revision) return existing.promise;
    this.detailErrors.delete(id);
    const epoch = this.snapshotEpoch;
    const pending = transport.getWorkflowRun(id).then(run => {
      if (epoch !== this.snapshotEpoch || this.disposed) return false;
      const current = this.workflowRuns.find(r => r.id === id);
      if (before && !current) return false;
      if (run.id !== id) throw new Error('Unexpected run ID');
      if (current && ((current.revision ?? 0) > (run.revision ?? 0) ||
        (isFinalRun(current) && current.status !== run.status))) {
        if (current.summary_only) throw new Error('Run details are out of date');
        return true;
      }
      this.upsertWorkflowRun(run);
      return true;
    }).catch(error => {
      if (epoch === this.snapshotEpoch && !this.disposed && this.runDetails.get(id)?.promise === pending &&
          this.workflowRuns.find(r => r.id === id) === before) {
        this.detailErrors.set(id, String(error));
      }
      return false;
    }).finally(() => {
      if (this.runDetails.get(id)?.promise === pending) this.runDetails.delete(id);
    });
    this.runDetails.set(id, { revision: before?.revision, promise: pending });
    return pending;
  }

  async refreshWorkflowRuns(older = false) {
    if (!this.isDesktop || this.refreshingRuns) return;
    this.refreshingRuns = true;
    this.runsError = '';
    const before = new Map(this.workflowRuns.map((run) => [run.id, run]));
    const epoch = this.snapshotEpoch;
    try {
      if (this.compactRuns) {
        const page = await transport.runSummaries(false, older ? this.olderRunsCursor : null);
        if (epoch !== this.snapshotEpoch || this.disposed) return;
        this.olderRunsCursor = page.next_cursor;
        this.mergeSummaries(page.runs, before);
        this.loadActiveDetail();
      } else {
        const runs = await transport.listWorkflowRuns();
        if (epoch === this.snapshotEpoch && !this.disposed) this.mergeWorkflowRuns(runs, before);
      }
    } catch (error) {
      if (epoch === this.snapshotEpoch && !this.disposed) this.runsError = String(error);
    } finally {
      this.refreshingRuns = false;
      if (epoch !== this.snapshotEpoch && !this.disposed && this.compactRuns) void this.refreshWorkflowRuns();
    }
  }

  private mergeWorkflowRuns(runs: WorkflowRun[], before: Map<string, WorkflowRun>) {
    // Keep live updates and deletions that happened while the snapshot was in flight.
    const current = new Map(this.workflowRuns.map((run) => [run.id, run]));
    const merged = new Map(runs.map((run) => [run.id, run]));
    for (const [id, run] of current) {
      const snapshot = merged.get(id);
      if (before.get(id) !== run || (snapshot && isFinalRun(run) && run.status !== snapshot.status)) {
        merged.set(id, run);
      }
    }
    for (const id of before.keys()) {
      if (!current.has(id)) merged.delete(id);
    }
    this.workflowRuns = Array.from(merged.values());
  }

  async openRunSession(run: WorkflowRun) {
    // Recover a session created while the event stream was disconnected.
    if (!this.sessions.some((s) => s.id === run.session_id)) {
      await this.resyncFromDaemon();
      if (this.activeView !== 'runs' || this.selectedRunId !== run.id) return;
    }
    if (this.sessions.some((s) => s.id === run.session_id)) {
      this.selectSession(run.session_id);
    } else {
      this.pushToast('This session is no longer available.', 'warning');
    }
  }

  private upsertWorkflowRun(run: WorkflowRun) {
    this.detailErrors.delete(run.id);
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
    if (ev.type !== 'session_created') {
      const current = this.workflowRuns.find((r) => r.id === ev.run.id);
      if (current && isFinalRun(current) && current.status !== ev.run.status) return;
      if (current?.revision && ev.run.revision && ev.run.revision < current.revision) return;
    }
    switch (ev.type) {
      case 'session_created': {
        if (!this.sessions.some((s) => s.id === ev.session.id)) {
          this.sessions.unshift(mapRustSession(ev.session, undefined, this.providers));
        }
        break;
      }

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

      case 'check_completed': {
        this.upsertWorkflowRun(ev.run);
        break;
      }

      case 'gate_awaiting_decision':
      case 'run_updated': {
        const prev = this.workflowRuns.find((r) => r.id === ev.run.id)?.status;
        this.upsertWorkflowRun(ev.run);
        const session = this.sessions.find((s) => s.id === ev.run.session_id);
        // An old run can be aborted while a different turn is streaming here.
        const latest = session?.messages.at(-1);
        if (ev.run.status !== 'running' && session?.status === 'streaming' &&
            !this.pendingTurns.has(session.id) && latest?.role === 'assistant' &&
            ev.run.steps.some((step) => step.assistant_message_id === latest.id)) {
          session.status = 'idle';
        }
        if (prev !== 'completed' && ev.run.status === 'completed') {
          this.pushToast(`Workflow "${ev.run.workflow_title}" completed.`, 'success');
          void this.notifyDesktop(
            'Workflow completed',
            `"${ev.run.workflow_title}" finished.`
          );
        }
        if (ev.type === 'gate_awaiting_decision') {
          void this.notifyDesktop(
            'Decision gate awaiting input',
            `"${ev.run.workflow_title}" is paused at "${ev.gate.step_title}".`
          );
        }
        break;
      }
    }
  }

  openWorkflowEditor(
    workflowId?: string,
    scope: 'global' | 'workspace' = 'global',
    workspaceId?: string | null
  ) {
    this.usagePopoverOpen = false;
    this.workflowPickerOpen = false;
    this.modelPickerOpen = false;
    this.editingWorkflowTarget = workflowId
      ? { id: workflowId, scope, workspaceId: workspaceId ?? null }
      : null;
    this.activeView = 'workflows';
  }

  async openWorkflowLauncher(target?: { id: string; scope: string; workspaceId: string | null }) {
    if (this.activeView === 'workflows' && this.workflowExitGuard) {
      this.workflowExitGuard(() => {
        this.view = 'chat';
        void this.openWorkflowLauncher(target);
      });
      return;
    }
    const workspaceId = target
      ? target.workspaceId
      : this.activeWorkspace?.id ?? this.workspaces[0]?.id;
    if (!workspaceId || !this.getWorkspace(workspaceId)) {
      this.pushToast('Select a project before running this workflow.', 'warning');
      return;
    }

    const view = this.activeView;
    const sessionId = this.activeSessionId;
    if (!(await this.refreshWorkflowsAndSkills(workspaceId))) return;
    if (this.activeView !== view || this.activeSessionId !== sessionId) return;
    if (target && !findWorkflow(this.workflows, target.id, target.scope, workspaceId)) {
      this.pushToast(`Workflow "${target.id}" is unavailable in this project. Refresh and select it again.`, 'warning');
      return;
    }

    try {
      const current = this.activeSession;
      if (current?.mode !== 'work' || current.workspace_id !== workspaceId ||
          current.status === 'streaming' || this.getSessionBlockingWorkflowRun(current.id)) {
        // Keep the existing conversation intact when launching into another project.
        await this.createSession('work', workspaceId);
      }
      if (this.activeSession?.mode !== 'work' || this.activeWorkspace?.id !== workspaceId) {
        this.pushToast('Could not open a work session in the selected project.', 'error');
        return;
      }
      this.launchTarget = target ? { ...target, workspaceId } : null;
      this.activeView = 'chat';
      this.modelPickerOpen = false;
      this.workflowPickerOpen = true;
    } catch (error) {
      this.pushToast(String(error), 'error');
    }
  }

  async refreshWorkflowsAndSkills(workspaceId?: string | null): Promise<boolean> {
    if (!this.isDesktop) return true;
    const request = ++this.inventoryRequest;
    const wsId = workspaceId === undefined ? (this.activeSession?.workspace_id ?? null) : workspaceId;
    try {
      const [wfs, discovered, trigs] = await Promise.all([
        transport.listWorkflows(wsId),
        transport.listSkills(wsId),
        transport.listTriggers()
      ]);
      if (request !== this.inventoryRequest) return false;
      this.workflows = wfs;
      this.skills = discovered;
      this.triggers = trigs;
      return true;
    } catch (error) {
      if (request === this.inventoryRequest) this.pushToast(`Could not refresh workflows: ${error}`, 'error');
      return false;
    }
  }

  async refreshTriggers() {
    if (!this.isDesktop) return;
    try {
      this.triggers = await transport.listTriggers();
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
    target: {
      scope: string;
      workspaceId: string;
      lockProvider: boolean;
      payload?: unknown;
      checkCommands?: Record<string, string>;
      skipChecks?: string[];
    }
  ) {
    const session = this.activeSession;
    if (!session) return false;
    if (session.mode !== 'work' || !session.workspace_id) {
      this.pushToast('Switch to a Work project session before starting a workflow.', 'warning');
      return false;
    }
    if (target.workspaceId !== session.workspace_id) {
      this.pushToast('The project changed. Select the workflow again.', 'warning');
      return false;
    }
    const cleanGoal = userGoal.trim();
    if (!cleanGoal) {
      this.pushToast('Enter a task goal to start the workflow.', 'warning');
      return false;
    }
    const workflow = findWorkflow(this.workflows, workflowId, target.scope, target.workspaceId);
    if (!workflow) {
      this.pushToast('This workflow is no longer available in this project. Refresh and select it again.', 'warning');
      return false;
    }
    if (workflow.plan_approval && target.lockProvider) {
      this.pushToast('This workflow requires its configured read-only planner.', 'warning');
      return false;
    }
    const needsProvider = workflow.steps?.some((s) => s.kind === 'skill') ?? true;
    if (workflow.trigger_input_step && target.payload == null) {
      this.pushToast(`Step ${workflow.trigger_input_step} requires trigger.json.`, 'warning');
      return false;
    }
    const provider = this.activeProvider;
    const model = provider && this.activeModel;
    if (this.policyProblem || (needsProvider && !this.getModel(provider.id, model.model_id))) {
      this.pushToast(this.policyProblem || selectionError, 'warning');
      return false;
    }
    if (needsProvider && !provider?.enabled) {
      this.pushToast(provider ? `${provider.name} is disabled.` : 'Select a provider.', 'warning');
      return false;
    }
    if (!this.isDesktop) {
      this.pushToast('Launch the Cockpit desktop app to run live workflows.', 'warning');
      return false;
    }

    const cleanedCommands: Record<string, string> = {};
    if (target.checkCommands) {
      for (const [stepId, cmd] of Object.entries(target.checkCommands)) {
        const trimmed = cmd.trim();
        if (trimmed) cleanedCommands[stepId] = trimmed;
      }
    }

    const launchTarget = this.launchTarget;
    try {
      const run = await transport.startWorkflowRun({
        sessionId: session.id,
        workspaceId: session.workspace_id,
        expectedScope: target.scope,
        expectedDefinitionSha256: workflow.plan_approval?.definition_sha256,
        lockProvider: target.lockProvider,
        workflowId,
        providerId: needsProvider ? provider.id : '',
        modelId: needsProvider ? model.model_id : '',
        userGoal: cleanGoal,
        payload: target.payload,
        reasoningEffort: session.reasoning_effort,
        checkCommands: cleanedCommands,
        skipChecks: target.skipChecks ?? []
      });
      // A short script can finish over SSE before the start request returns.
      if (!this.workflowRuns.some((r) => r.id === run.id)) this.upsertWorkflowRun(run);
      if (this.composerDrafts.get(session.id)?.text.trim() === cleanGoal) {
        this.updateComposerDraft(session.id, { text: '' });
      }
      if (this.activeSessionId === session.id && this.launchTarget === launchTarget) {
        this.workflowPickerOpen = false;
      }
      return true;
    } catch (error: unknown) {
      this.pushToast(String(error), 'error');
      return false;
    }
  }

  private async submitRunAction(runId: string, send: () => Promise<WorkflowRun>) {
    const before = this.workflowRuns.find((r) => r.id === runId);
    if (!before || isFinalRun(before) || this.pendingRunActions.has(runId)) return;
    this.pendingRunActions.add(runId);
    try {
      const updated = await send();
      if (updated.id !== runId) throw new Error('Unexpected run ID');
      return this.applyRunResponse(before, updated);
    } catch (error: unknown) {
      if (error instanceof GateConflictError && error.run.id === runId) {
        this.applyRunResponse(before, error.run);
        this.pushToast(error.message, 'warning');
      } else {
        this.pushToast(`Could not confirm this action. Check run status before retrying. ${String(error)}`, 'error');
        if (this.compactRuns) void this.loadWorkflowRun(runId);
      }
    } finally {
      this.pendingRunActions.delete(runId);
    }
  }

  private applyRunResponse(before: WorkflowRun, updated: WorkflowRun) {
    const current = this.workflowRuns.find((r) => r.id === before.id);
    // Neither an acknowledgement nor a conflict may resurrect deleted history
    // or overwrite a newer live step. Final outcomes cannot be reopened.
    if (!current || isFinalRun(current)) return current;
    if (current.revision && updated.revision && current.revision > updated.revision) return current;
    if (!isFinalRun(updated) && !sameRunProgress(before, current)) return current;
    this.upsertWorkflowRun(updated);
    return updated;
  }

  async decideWorkflowGate(
    runId: string,
    gateId: string,
    gateRevision: number,
    decision: GateDecisionPayload
  ) {
    if (this.workflowRuns.find(r => r.id === runId)?.summary_only) return;
    await this.submitRunAction(runId, () => transport.decideGate(runId, gateId, gateRevision, decision));
  }

  async abortWorkflow(runId: string, note?: string) {
    const run = await this.submitRunAction(runId, () => transport.abortWorkflowRun(runId, note ?? null));
    if (run?.status === 'aborted') this.pushToast('Workflow aborted.', 'info');
    if (run?.status === 'completed') this.pushToast('Workflow already completed.', 'info');
  }

  async resumeWorkflow(runId: string, confirmUnknown = false) {
    await this.submitRunAction(runId, () => transport.resumeWorkflowRun(runId, confirmUnknown));
  }
}

export const cockpit = new CockpitStore();
