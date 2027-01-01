import {
  allowedConfig, checkWorkflow, concreteId, policyError, providerId, requirePins, requireSelection, selectionError
} from '$lib/modelPolicy';
import type { LocalRun, LocalRunRequest, LocalRunPreview, RunAction } from '$lib/types/localRuns';
import type { RefreshMode } from '$lib/stores/usageRefresh';
import { invoke, isTauri } from '@tauri-apps/api/core';
import type {
  ApprovalPolicy,
  AttachmentItem,
  BackendCapabilities,
  BackendHealth,
  BudgetExtensionRequest,
  ContinuationPolicy,
  ContinuationPolicyInput,
  DaemonDelegationEvent,
  DaemonNotificationEvent,
  DeadlineConfig,
  DelegationNode,
  GateDecisionPayload,
  GrokOAuthFlowStatus,
  InstructionDoc,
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
  RoleWorkspaceAccess,
  SessionPermissionOverrideRecord,
  SessionPermissionsResponse,
  RunSummaryPage,
  SkillSummary,
  TimeoutKind,
  TimeoutsConfig,
  ToolLimitPolicy,
  ToolLimitsConfig,
  TriggerDef,
  TriggerDetail,
  TriggerSummary,
  TriggerTickOutcome,
  TurnEvent,
  VerifierCoverage,
  WorkerStatus,
  WorkflowDefinition,
  WorkflowDetail,
  WorkflowRun,
  WorkflowStepRun,
  WorkflowSummary,
  WorkflowValidateResult,
  WorkspaceSnapshot
} from '$lib/types/cockpit';

export interface DaemonConnection {
  label?: string;
  base_url: string;
  token: string;
  mode: 'remote' | 'local_attached' | 'local_spawned' | 'dev_env' | string;
}

export type DaemonConnectionStatus = 'connected' | 'reconnecting' | 'disconnected';

export class GateConflictError extends Error {
  readonly run: WorkflowRun;

  constructor(message: string, run: WorkflowRun) {
    super(message);
    this.name = 'GateConflictError';
    this.run = run;
  }
}

export interface ConsultTimeoutPayload {
  error?: { code?: string; message?: string };
  failure?: string | null;
  timeout_kind?: TimeoutKind | string | null;
  timeout_source?: string | null;
  partial_output?: string | null;
  answer?: string | null;
  tool_limit_reached?: boolean;
  stop_reason?: string | null;
  decision?: ConsultDecision;
  actual?: ConsultActual;
  session?: RustSessionRecord;
  message_id?: string;
}

export class ConsultTimeoutError extends Error {
  readonly payload: ConsultTimeoutPayload;

  constructor(message: string, payload: ConsultTimeoutPayload) {
    super(message);
    this.name = 'ConsultTimeoutError';
    this.payload = payload;
  }
}

export class ConsultToolLimitError extends Error {
  readonly payload: ConsultResponse;

  constructor(message: string, payload: ConsultResponse) {
    super(message);
    this.name = 'ConsultToolLimitError';
    this.payload = payload;
  }
}

export interface ToolApproval {
  id: string;
  session_id: string;
  action: Record<string, unknown>;
  can_remember: boolean;
}

export type ToolDecision = 'once' | 'always' | 'deny';

export interface TurnEventEnvelope {
  session_id: string;
  message_id: string;
  event: TurnEvent;
}

export interface RustWorkspaceRecord {
  id: string;
  name: string;
  root_path: string;
  memory_rel_path: string | null;
  default_provider: string | null;
  default_model: string | null;
  created_at: string;
  last_opened_at: string | null;
}

export interface RustSessionBindingRecord {
  id: string;
  session_id: string;
  provider_id: string;
  transport_kind: string;
  model_id: string;
  provider_session_id: string;
  last_synced_msg_seq: number;
  memory_sha256: string | null;
  created_at: string;
  last_used_at: string;
  invalidated_at: string | null;
}

export interface RustToolInvocationRecord {
  id: string;
  session_id: string;
  message_id: string;
  call_id: string;
  tool_name: string;
  is_subagent: boolean;
  target_provider: string | null;
  target_model: string | null;
  target_provider_session_id: string | null;
  args_json: Record<string, unknown>;
  result_text: string | null;
  is_error: boolean;
  started_at: string;
  ended_at: string | null;
  duration_ms: number | null;
}

export interface RustUsageEventRecord {
  id: string;
  session_id: string;
  message_id: string | null;
  tool_invocation_id: string | null;
  workspace_id: string | null;
  provider_id: string;
  model_id: string;
  role_kind: 'driver' | 'subagent';
  mode: Mode;
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  latency_ms: number | null;
  usage_source: 'exact' | 'estimated' | 'unavailable';
  raw_usage_json: string | null;
  created_at: string;
}

export interface RustMessageRecord {
  id: string;
  session_id: string;
  seq: number;
  role: 'user' | 'assistant' | 'handoff';
  provider_id: string | null;
  model_id: string | null;
  reasoning_effort?: ReasoningEffort | null;
  content_md: string;
  reasoning_md: string | null;
  attachments_json: string;
  stop_reason: string | null;
  tool_limit_reached?: boolean;
  created_at: string;
  tool_invocations: RustToolInvocationRecord[];
  usage: RustUsageEventRecord | null;
}

export interface RustSessionRecord {
  id: string;
  workspace_id: string | null;
  mode: Mode;
  approval_policy?: ApprovalPolicy;
  permission_profile?: string | null;
  permission_overrides?: SessionPermissionOverrideRecord | null;
  title: string;
  active_provider: string | null;
  active_model: string | null;
  reasoning_effort?: ReasoningEffort | null;
  status: 'idle' | 'streaming' | 'error';
  created_at: string;
  updated_at: string;
  messages: RustMessageRecord[];
  bindings: RustSessionBindingRecord[];
}

export interface RustProviderBootstrap {
  health_stale?: boolean;
  models_stale?: boolean;
  checked_at?: string | null;
  id: string;
  display_name: string;
  enabled: boolean;
  is_builtin: boolean;
  transport: string;
  billing_mode: 'subscription' | 'payg' | 'local';
  binary: string | null;
  base_url: string | null;
  api_key_env: string | null;
  api_key_file: string | null;
  default_effort: string | null;
  timeouts?: DeadlineConfig | null;
  tool_limits?: ToolLimitPolicy | null;
  capabilities: BackendCapabilities | null;
  model_catalog: string[];
  credits_balance_usd: number | null;
  input_price_per_mtok: number | null;
  output_price_per_mtok: number | null;
  health: {
    reachable: boolean;
    authenticated: boolean | null;
    version: string | null;
    message: string | null;
  };
  models: Array<{
    provider_id: string;
    model_id: string;
    display_name: string;
    context_window: number | null;
    supports_reasoning: boolean | null;
    effort_levels?: ReasoningEffort[] | null;
  }>;
}

export interface BootstrapPayload {
  // Supplied by this client from a separate capability probe on every resync.
  modelPolicy?: boolean;
  workspaces: RustWorkspaceRecord[];
  sessions: RustSessionRecord[];
  usage_events: RustUsageEventRecord[];
  providers: RustProviderBootstrap[];
  quotas: ProviderQuota[];
  workflows: WorkflowSummary[];
  workflow_runs: WorkflowRun[];
  active_runs?: RunSummaryPage;
  skill_dirs: string[];
  skills: SkillSummary[];
  timeouts?: TimeoutsConfig;
  tool_limits?: ToolLimitsConfig;
  permission_profiles?: Record<string, PermissionProfile>;
  default_permission_profile?: string | null;
  continuation?: ContinuationPolicyInput;
  budgets?: MilestoneBudgetInput;
}

export type RustWorkflowEvent =
  | { type: 'session_created'; session: RustSessionRecord }
  | {
      type: 'step_turn_started';
      run: WorkflowRun;
      step: WorkflowStepRun;
      session_title: string;
      user_message: RustMessageRecord;
      assistant_message: RustMessageRecord;
    }
  | { type: 'run_updated'; run: WorkflowRun }
  | { type: 'gate_awaiting_decision'; run: WorkflowRun; gate: WorkflowStepRun }
  | { type: 'check_completed'; run: WorkflowRun; step: WorkflowStepRun };

export type ConsultPolicy = 'continue' | 'resume' | 'fresh' | 'compact';
export type WikiPage = { id: string; project: boolean; title: string; body: string; pinned: boolean; updated_at: string; revision: number };
export type Wiki = { enabled: boolean; advisers: boolean; workspace_id: string | null; pages: WikiPage[] };
type TeamModel = { provider: string; model: string };

function checkedTeam(preview: TeamPreview) {
  const { driver, roles } = preview.changes;
  if (driver) requireSelection(driver.provider, driver.model);
  for (const role of roles) requireSelection(role.provider, role.model);
  return preview;
}

// Cards and past outputs retain their attribution. Only the live roster
// supplies assignments to Ask, revisions, Board tasks and swarm controls.
function liveBoard(board: Board) {
  return { ...board, roles: board.roles.filter(r => providerId(r.provider) && concreteId(r.model)) };
}

export type TeamPreview = {
  session: string;
  previous: [string | null, string | null];
  expected: BoardRole[];
  changes: { driver: TeamModel | null; roles: BoardRole[]; remove: string[] };
};
export type BoardRole = {
  name: string;
  provider: string;
  model: string;
  instructions: string;
  workspace_access?: RoleWorkspaceAccess;
  permission_profile?: string | null;
};
export type BoardCard = { id: string; prompt: string; agent: string | null; session_id: string | null;
  provider: string | null; model: string | null; status: string; answer: string | null;
  created_at: string; cache_read: number | null; first_text_ms: number | null };
export type BoardPin = {id:string; version:number};
export type PlanTask = {
  id:string; revision:number; title:string; brief:string; role:string;
  depends:string[]; input:BoardPin|null; status:'draft'|'running'|'review'|'failed'|'done';
  approved:number|null; error:string|null;
};
export type BoardSnapshot = {body:string; agent:string|null; model:string|null; provider:string|null; saved_at:string};
export type BoardArtifact = {version?:number; card_id:string; title:string; agent:string|null; provider:string|null; model:string|null; saved_at:string};
export type BoardWorkerStatus = {
  name: string;
  role?: string | null;
  status: WorkerStatus | 'running';
  failed: boolean;
  is_verifier: boolean;
  depends_on?: string[];
  missing_prerequisites?: string[];
};

export type Board = {
  tasks?:PlanTask[];
  artifacts?:BoardArtifact[];
  acp_roles?:boolean;
  roles: BoardRole[];
  cards: BoardCard[];
  status: string;
  coordinator?: string | null;
  delegations?: DelegationNode[];
  continuation?: ContinuationPolicy | null;
  verifier_coverage?: VerifierCoverage | null;
  worker_statuses?: BoardWorkerStatus[];
};
export interface ConsultRequest {
  driver_id: string;
  provider_id: string;
  model_id: string;
  agent: string;
  session_policy: ConsultPolicy;
  user_text: string;
  workspace_access?: RoleWorkspaceAccess;
  workspace_root?: string | null;
  permission_profile?: string | null;
  fresh_context?: boolean;
  exclude_implementer_conclusions?: boolean;
  timeouts?: DeadlineConfig | null;
  tool_limits?: ToolLimitPolicy | null;
  milestone_id?: string | null;
  delegation_id?: string | null;
}

export interface ConsultResponse {
  session: RustSessionRecord;
  failure: string | null;
  message_id: string;
  decision: ConsultDecision;
  actual: ConsultActual;
  answer?: string | null;
  timeout_kind?: TimeoutKind | string | null;
  timeout_source?: string | null;
  partial_output?: string | null;
  tool_limit_reached?: boolean;
  stop_reason?: string | null;
}
export interface ConsultDecision {
  action: 'resume' | 'compact' | 'fresh';
  reason: string;
  idle_secs: number | null;
  context_tokens: number;
  forecast: { samples: number; hit_percent: number | null; expected_cached_tokens: number | null };
  resume_equivalent_tokens: number | null;
  compact_tokens: number | null;
}
export interface ConsultActual {
  resumed: boolean;
  cache_read_tokens: number | null;
  input_tokens: number | null;
  first_text_ms: number | null;
  latency_ms: number;
}

export interface SendTurnAck {
  session_title: string;
  user_message: RustMessageRecord;
  assistant_message: RustMessageRecord;
}

export interface SendTurnParams {
  sessionId: string;
  providerId: string;
  modelId: string;
  mode: Mode;
  approvalPolicy: ApprovalPolicy;
  reasoningEffort: ReasoningEffort;
  userText: string;
  attachments: AttachmentItem[];
  timeouts?: DeadlineConfig | null;
  toolLimits?: ToolLimitPolicy | null;
  permissionProfile?: string | null;
  permissionOverrides?: PermissionOverride | null;
  milestoneId?: string | null;
}

export interface StreamController {
  cancel: () => void;
}

function readDevEnvConnection(): DaemonConnection | null {
  const env = (import.meta as unknown as { env?: Record<string, string | undefined> }).env;
  const url = env?.VITE_COCKPITD_URL?.trim();
  const token = env?.VITE_COCKPITD_TOKEN?.trim();
  if (url && token) {
    return {
      base_url: url.replace(/\/+$/, ''),
      token,
      mode: 'dev_env'
    };
  }
  return null;
}

export class CockpitTransport {
  readonly isDesktop: boolean;

  private connectionPromise: Promise<DaemonConnection | null> | null = null;
  private turnListeners = new Set<(env: TurnEventEnvelope) => void>();
  private workflowListeners = new Set<(ev: RustWorkflowEvent) => void>();
  private delegationListeners = new Set<(ev: DaemonDelegationEvent) => void>();
  private notificationListeners = new Set<(ev: DaemonNotificationEvent) => void>();
  private resyncListeners = new Set<() => void>();
  private statusListeners = new Set<(status: DaemonConnectionStatus) => void>();

  private sseAbort: AbortController | null = null;
  private sseRunning = false;
  private streamAttempt: AbortController | null = null;
  private resumeDelay?: () => void;

  reconnect() {
    this.streamAttempt?.abort('reconnect');
    this.resumeDelay?.();
    this.ensureSseLoop();
  }

  constructor() {
    const inTauri = typeof window !== 'undefined' && isTauri();
    const devConn = typeof window !== 'undefined' ? readDevEnvConnection() : null;
    this.isDesktop = inTauri || devConn !== null;
  }

  async getConnection(): Promise<DaemonConnection | null> {
    if (!this.isDesktop) return null;
    if (!this.connectionPromise) {
      this.connectionPromise = (async () => {
        if (typeof window !== 'undefined' && isTauri()) {
          const conn = await invoke<DaemonConnection>('get_daemon_connection');
          return {
            ...conn,
            base_url: conn.base_url.replace(/\/+$/, '')
          };
        }
        return readDevEnvConnection();
      })();
    }
    try {
      return await this.connectionPromise;
    } catch (error) {
      this.connectionPromise = null;
      throw error;
    }
  }

  private async requestJson<T>(
    method: string,
    path: string,
    body?: unknown,
    signal?: AbortSignal
  ): Promise<T> {
    const conn = await this.getConnection();
    if (!conn) {
      throw new Error('Cockpit daemon connection is not available.');
    }

    const headers: Record<string, string> = {
      Authorization: `Bearer ${conn.token}`
    };
    if (body !== undefined) {
      headers['Content-Type'] = 'application/json';
    }

    const resp = await fetch(`${conn.base_url}${path}`, {
      signal,
      cache: 'no-store',
      redirect: 'error',
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined
    });

    if (resp.status === 204) {
      return undefined as T;
    }

    const text = await resp.text();
    let parsed: unknown = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = text;
      }
    }

    if (!resp.ok) {
      const obj = parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : null;
      const errObj =
        obj?.error && typeof obj.error === 'object'
          ? (obj.error as Record<string, unknown>)
          : null;
      const message =
        (typeof errObj?.message === 'string' && errObj.message) ||
        (typeof parsed === 'string' && parsed) ||
        `HTTP ${resp.status}`;

      if (resp.status === 409 && obj?.run && typeof obj.run === 'object') {
        throw new GateConflictError(message, obj.run as WorkflowRun);
      }
      if (
        resp.status === 504 &&
        obj &&
        ('timeout_kind' in obj || 'partial_output' in obj || errObj?.code === 'consult_timeout')
      ) {
        throw new ConsultTimeoutError(message, obj as ConsultTimeoutPayload);
      }
      throw new Error(message);
    }

    return parsed as T;
  }

  private notifyStatus(status: DaemonConnectionStatus) {
    for (const listener of this.statusListeners) {
      listener(status);
    }
  }

  private ensureSseLoop() {
    if (!this.isDesktop || this.sseRunning) return;
    if (
      this.turnListeners.size === 0 &&
      this.workflowListeners.size === 0 &&
      this.delegationListeners.size === 0 &&
      this.notificationListeners.size === 0 &&
      this.resyncListeners.size === 0 &&
      this.statusListeners.size === 0
    ) {
      return;
    }

    this.sseRunning = true;
    const abort = new AbortController();
    this.sseAbort = abort;

    void (async () => {
      let attempt = 0;

      while (!abort.signal.aborted) {
        const stream = new AbortController();
        this.streamAttempt = stream;
        const stop = () => stream.abort();
        abort.signal.addEventListener('abort', stop, { once: true });
        // The daemon sends a keepalive every 15 seconds. A sleeping laptop
        // can retain a dead TCP connection indefinitely after a network change.
        let expiry = setTimeout(stop, 45000);
        const heartbeat = () => {
          clearTimeout(expiry);
          expiry = setTimeout(stop, 45000);
        };
        try {
          const conn = await this.getConnection();
          if (!conn || stream.signal.aborted) throw new Error('No connection');
          const resp = await fetch(`${conn.base_url}/api/events`, {
            method: 'GET',
            headers: {
              Authorization: `Bearer ${conn.token}`,
              Accept: 'text/event-stream'
            },
            signal: stream.signal, redirect: 'error'
          });

          if (!resp.ok || !resp.body) {
            throw new Error(`SSE stream returned HTTP ${resp.status}`);
          }

          const wasDisconnected = attempt > 0;
          attempt = 0;
          this.notifyStatus('connected');

          if (wasDisconnected) {
            for (const listener of this.resyncListeners) {
              listener();
            }
          }

          heartbeat();
          await this.consumeSseStream(resp.body, stream.signal, heartbeat);
        } catch {
          if (abort.signal.aborted) break;
        } finally {
          clearTimeout(expiry);
          abort.signal.removeEventListener('abort', stop);
          this.streamAttempt = null;
        }

        if (abort.signal.aborted) break;
        attempt += 1;
        this.notifyStatus('reconnecting');
        // An explicit return from sleep or network recovery is a fresh signal.
        // Keep the normal exponential backoff for actual stream failures.
        if (stream.signal.reason === 'reconnect') continue;
        const delayMs = Math.min(5000, 500 * Math.pow(2, Math.min(attempt - 1, 4)));
        await new Promise<void>((resolve) => {
          const done = () => {
            clearTimeout(timer);
            abort.signal.removeEventListener('abort', done);
            this.resumeDelay = undefined;
            resolve();
          };
          const timer = setTimeout(done, delayMs);
          this.resumeDelay = done;
          abort.signal.addEventListener('abort', done, { once: true });
        });
      }

      this.sseRunning = false;
      this.sseAbort = null;
      this.notifyStatus('disconnected');
    })();
  }

  private maybeStopSseLoop() {
    if (
      this.turnListeners.size === 0 &&
      this.workflowListeners.size === 0 &&
      this.delegationListeners.size === 0 &&
      this.notificationListeners.size === 0 &&
      this.resyncListeners.size === 0 &&
      this.statusListeners.size === 0
    ) {
      this.sseAbort?.abort();
    }
  }

  private async consumeSseStream(
    body: ReadableStream<Uint8Array>,
    signal: AbortSignal,
    heartbeat: () => void
  ): Promise<void> {
    const reader = body.getReader();
    const decoder = new TextDecoder('utf-8');
    let buffer = '';
    let eventName = 'message';
    let dataLines: string[] = [];

    const dispatchFrame = () => {
      if (dataLines.length === 0) {
        eventName = 'message';
        return;
      }
      const rawData = dataLines.join('\n');
      const currentEvent = eventName;
      eventName = 'message';
      dataLines = [];

      if (currentEvent === 'resync_required') {
        for (const listener of this.resyncListeners) {
          listener();
        }
        return;
      }

      let payload: unknown;
      try {
        payload = JSON.parse(rawData);
      } catch {
        return;
      }

      if (currentEvent === 'turn_event') {
        if (
          payload &&
          typeof payload === 'object' &&
          'event' in payload &&
          'session_id' in payload &&
          'message_id' in payload
        ) {
          for (const listener of this.turnListeners) {
            listener(payload as TurnEventEnvelope);
          }
        }
      } else if (currentEvent === 'workflow_event') {
        if (payload && typeof payload === 'object' && 'type' in payload) {
          for (const listener of this.workflowListeners) {
            listener(payload as RustWorkflowEvent);
          }
        }
      } else if (currentEvent === 'delegation') {
        if (payload && typeof payload === 'object' && 'delegation' in payload) {
          for (const listener of this.delegationListeners) {
            listener(payload as DaemonDelegationEvent);
          }
        }
      } else if (currentEvent === 'notification') {
        if (payload && typeof payload === 'object' && 'kind' in payload && 'title' in payload) {
          for (const listener of this.notificationListeners) {
            listener(payload as DaemonNotificationEvent);
          }
        }
      }
    };

    try {
      while (!signal.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        heartbeat();
        buffer += decoder.decode(value, { stream: true });

        let nlIndex = buffer.indexOf('\n');
        while (nlIndex !== -1) {
          let line = buffer.slice(0, nlIndex);
          buffer = buffer.slice(nlIndex + 1);
          if (line.endsWith('\r')) {
            line = line.slice(0, -1);
          }

          if (line === '') {
            dispatchFrame();
          } else if (line.startsWith(':')) {
            // Keepalive comment frame; ignore.
          } else if (line.startsWith('event:')) {
            eventName = line.slice(6).trim();
          } else if (line.startsWith('data:')) {
            const val = line.slice(5);
            dataLines.push(val.startsWith(' ') ? val.slice(1) : val);
          }

          nlIndex = buffer.indexOf('\n');
        }
      }
    } finally {
      reader.releaseLock();
    }
  }

  // A worker can be upgraded or replaced without changing its URL or version.
  // Recheck before each start. Reads, cancellation and denials remain available.
  private async supportsModelPolicy() {
    const response = await this.getCapabilities().catch(() => null);
    return response?.capabilities?.model_policy_v1 === true;
  }

  private async policyRequest<T>(method: string, path: string, body?: unknown, signal?: AbortSignal) {
    if (!await this.supportsModelPolicy()) throw Error(policyError);
    return this.requestJson<T>(method, path, body, signal);
  }

  async bootstrap(): Promise<BootstrapPayload | null> {
    if (!this.isDesktop) return null;
    const [data, modelPolicy] = await Promise.all([
      this.requestJson<BootstrapPayload>('GET', '/api/bootstrap?compact=true', undefined, AbortSignal.timeout(30000)),
      this.supportsModelPolicy()
    ]);
    return { ...data, modelPolicy };
  }

  providerSnapshot() {
    return this.requestJson<RustProviderBootstrap[]>('GET', '/api/bootstrap/providers', undefined, AbortSignal.timeout(8000));
  }

  async subscribeTurnEvents(
    onEnvelope: (env: TurnEventEnvelope) => void
  ): Promise<() => void> {
    if (!this.isDesktop) return () => {};
    this.turnListeners.add(onEnvelope);
    this.ensureSseLoop();
    return () => {
      this.turnListeners.delete(onEnvelope);
      this.maybeStopSseLoop();
    };
  }

  async subscribeWorkflowEvents(
    onEvent: (event: RustWorkflowEvent) => void
  ): Promise<() => void> {
    if (!this.isDesktop) return () => {};
    this.workflowListeners.add(onEvent);
    this.ensureSseLoop();
    return () => {
      this.workflowListeners.delete(onEvent);
      this.maybeStopSseLoop();
    };
  }

  subscribeResync(onResync: () => void): () => void {
    if (!this.isDesktop) return () => {};
    this.resyncListeners.add(onResync);
    this.ensureSseLoop();
    return () => {
      this.resyncListeners.delete(onResync);
      this.maybeStopSseLoop();
    };
  }

  subscribeConnectionStatus(onStatus: (status: DaemonConnectionStatus) => void): () => void {
    if (!this.isDesktop) return () => {};
    this.statusListeners.add(onStatus);
    this.ensureSseLoop();
    return () => {
      this.statusListeners.delete(onStatus);
      this.maybeStopSseLoop();
    };
  }

  subscribeDelegationEvents(onEvent: (event: DaemonDelegationEvent) => void): () => void {
    if (!this.isDesktop) return () => {};
    this.delegationListeners.add(onEvent);
    this.ensureSseLoop();
    return () => {
      this.delegationListeners.delete(onEvent);
      this.maybeStopSseLoop();
    };
  }

  subscribeNotificationEvents(onEvent: (event: DaemonNotificationEvent) => void): () => void {
    if (!this.isDesktop) return () => {};
    this.notificationListeners.add(onEvent);
    this.ensureSseLoop();
    return () => {
      this.notificationListeners.delete(onEvent);
      this.maybeStopSseLoop();
    };
  }

  async createSession(args: {
    workspace_id: string | null;
    mode: Mode;
    title: string;
    active_provider: string | null;
    active_model: string | null;
    reasoning_effort?: ReasoningEffort | null;
  }): Promise<RustSessionRecord | null> {
    if (!this.isDesktop) return null;
    requirePins(args.active_provider, args.active_model);
    const body: Record<string, unknown> = {
      workspace_id: args.workspace_id,
      mode: args.mode,
      title: args.title,
      active_provider: args.active_provider,
      active_model: args.active_model
    };
    if (args.reasoning_effort !== undefined) {
      body.reasoning_effort = args.reasoning_effort;
    }
    return await this.requestJson<RustSessionRecord>('POST', '/api/sessions', body);
  }

  async updateSessionEffort(sessionId: string, reasoningEffort: ReasoningEffort): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('PATCH', `/api/sessions/${encodeURIComponent(sessionId)}`, {
      reasoning_effort: reasoningEffort
    });
  }

  async renameSession(sessionId: string, title: string): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('PATCH', `/api/sessions/${encodeURIComponent(sessionId)}`, {
      title
    });
  }

  async deleteSession(sessionId: string): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('DELETE', `/api/sessions/${encodeURIComponent(sessionId)}`);
  }

  async updateSessionModel(sessionId: string, providerId: string, modelId: string): Promise<void> {
    if (!this.isDesktop) return;
    requireSelection(providerId, modelId);
    await this.requestJson<void>('PATCH', `/api/sessions/${encodeURIComponent(sessionId)}`, {
      provider_id: providerId,
      model_id: modelId
    });
  }

  async updateSessionMode(
    sessionId: string,
    mode: Mode,
    workspaceId: string | null
  ): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('PATCH', `/api/sessions/${encodeURIComponent(sessionId)}`, {
      mode,
      workspace_id: workspaceId
    });
  }

  async upsertWorkspace(args: {
    name: string;
    root_path: string;
    default_provider?: string | null;
    default_model?: string | null;
  }): Promise<RustWorkspaceRecord | null> {
    if (!this.isDesktop) return null;
    requirePins(args.default_provider, args.default_model);
    return await this.requestJson<RustWorkspaceRecord>('POST', '/api/workspaces', {
      name: args.name,
      root_path: args.root_path,
      default_provider: args.default_provider ?? null,
      default_model: args.default_model ?? null
    });
  }

  async inspectWorkspace(workspaceId: string): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await this.requestJson<WorkspaceSnapshot>(
      'GET',
      `/api/workspaces/${encodeURIComponent(workspaceId)}/snapshot`
    );
  }

  async saveWikiPage(
    workspaceId: string,
    slug: string,
    content: string
  ): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await this.requestJson<WorkspaceSnapshot>(
      'PUT',
      `/api/workspaces/${encodeURIComponent(workspaceId)}/wiki/${encodeURIComponent(slug)}`,
      { content }
    );
  }

  async deleteWikiPage(workspaceId: string, slug: string): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await this.requestJson<WorkspaceSnapshot>(
      'DELETE',
      `/api/workspaces/${encodeURIComponent(workspaceId)}/wiki/${encodeURIComponent(slug)}`
    );
  }

  async saveGlobalInstruction(
    filename: 'AGENTS.md',
    content: string,
    workspaceId?: string | null
  ): Promise<InstructionDoc[] | null> {
    if (!this.isDesktop) return null;
    if (filename !== 'AGENTS.md') throw Error('Unsupported instruction file.');
    return await this.requestJson<InstructionDoc[]>(
      'PUT',
      `/api/instructions/${encodeURIComponent(filename)}`,
      {
        content,
        workspace_id: workspaceId ?? null
      }
    );
  }

  async invalidateBinding(bindingId: string): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('DELETE', `/api/bindings/${encodeURIComponent(bindingId)}`);
  }

  previewContext(id: string, body: object) {
    return this.policyRequest<{history:{role:string; content:string}[]; history_truncated?:boolean; synced:number; memory:string; roles:BoardRole[]; share:boolean}>(
      'POST', '/api/sessions/' + encodeURIComponent(id) + '/context', body);
  }

  wiki(id: string, edit?: object) {
    return this.requestJson<Wiki>(edit ? 'POST' : 'GET', '/api/sessions/' + encodeURIComponent(id) + '/wiki', edit);
  }

  async collaborate<T>(id: string, body: object) {
    const path = '/api/sessions/' + encodeURIComponent(id) + '/collaboration';
    const { action, turn } = body as { action?: string; turn?: Partial<ConsultRequest> };
    if (action === 'stop' || action === 'progress') return this.requestJson<T>('POST', path, body);
    if (action === 'background') requireSelection(turn?.provider_id, turn?.model_id);
    return this.policyRequest<T>('POST', path, body);
  }

  async changePlan(id: string, edit: object) {
    const { op, expected } = edit as { op?: string; expected?: TeamModel };
    const path = '/api/sessions/' + encodeURIComponent(id) + '/board/plan';
    if (op === 'send') {
      requireSelection(expected?.provider, expected?.model);
      return liveBoard(await this.policyRequest<Board>('POST', path, edit));
    }
    return liveBoard(await this.requestJson<Board>('POST', path, edit));
  }

  boardVersion(id: string, pin: BoardPin) {
    return this.requestJson<BoardSnapshot>('GET', '/api/sessions/' + encodeURIComponent(id) + '/board/artifacts/' + encodeURIComponent(pin.id) + '/' + pin.version);
  }

  boardArtifact(id: string, card: string) {
    return this.requestJson<string>('GET', '/api/sessions/' + encodeURIComponent(id) + '/board/artifacts/' + encodeURIComponent(card));
  }

  async previewTeam(id: string, planner: TeamModel, goal: string, signal: AbortSignal) {
    requireSelection(planner.provider, planner.model);
    return this.policyRequest<TeamPreview>('POST', '/api/sessions/' + encodeURIComponent(id) + '/board/configure',
      { action: 'preview', planner, goal }, signal).then(checkedTeam);
  }

  async applyTeam(preview: TeamPreview) {
    checkedTeam(preview);
    return this.policyRequest<void>('POST', '/api/sessions/' + encodeURIComponent(preview.session) + '/board/configure',
      { action: 'apply', preview });
  }

  async board(id: string, edit?: object) {
    const path = '/api/sessions/' + encodeURIComponent(id) + '/board';
    const { action, role } = (edit ?? {}) as { action?: string; role?: TeamModel };
    if (action === 'role') {
      requireSelection(role?.provider, role?.model);
      return liveBoard(await this.policyRequest<Board>('POST', path, edit));
    }
    return liveBoard(await this.requestJson<Board>(edit ? 'POST' : 'GET', path, edit));
  }

  async previewConsult(request: ConsultRequest, signal: AbortSignal) {
    requireSelection(request.provider_id, request.model_id);
    return this.policyRequest<{ decision: ConsultDecision }>(
      'POST', '/api/consult', { ...request, preview: true }, signal
    );
  }

  async consult(request: ConsultRequest, signal: AbortSignal): Promise<ConsultResponse> {
    requireSelection(request.provider_id, request.model_id);
    return this.policyRequest<ConsultResponse>('POST', '/api/consult', request, signal);
  }

  async sendDesktopTurn(params: SendTurnParams): Promise<SendTurnAck> {
    requireSelection(params.providerId, params.modelId);
    const body: Record<string, unknown> = {
      provider_id: params.providerId,
      model_id: params.modelId,
      mode: params.mode,
      approval_policy: params.approvalPolicy,
      user_text: params.userText,
      reasoning_effort: params.reasoningEffort,
      attachments: params.attachments.map((a) => ({
        path: a.path,
        media_type: a.media_type ?? null,
        display_name: a.name
      }))
    };
    if (params.timeouts !== undefined) body.timeouts = params.timeouts;
    if (params.toolLimits !== undefined) body.tool_limits = params.toolLimits;
    if (params.permissionProfile !== undefined) body.permission_profile = params.permissionProfile;
    if (params.permissionOverrides !== undefined) body.permission_overrides = params.permissionOverrides;
    if (params.milestoneId !== undefined) body.milestone_id = params.milestoneId;

    return await this.policyRequest<SendTurnAck>(
      'POST',
      `/api/sessions/${encodeURIComponent(params.sessionId)}/turns`,
      body,
      AbortSignal.timeout(30000)
    );
  }

  pendingApprovals() {
    return this.requestJson<ToolApproval[]>('GET', '/api/tool-approvals');
  }

  answerApproval(request: ToolApproval, decision: ToolDecision) {
    const path = '/api/sessions/' + encodeURIComponent(request.session_id) + '/tool-approvals/';
    if (decision === 'deny') return this.requestJson<void>('POST', path + encodeURIComponent(request.id), decision);
    return this.policyRequest<void>('POST', path + encodeURIComponent(request.id), decision);
  }

  clearApprovals(session: string) {
    return this.requestJson<void>('DELETE', '/api/sessions/' + encodeURIComponent(session) + '/tool-approvals');
  }

  async cancelDesktopTurn(sessionId: string): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('POST', `/api/sessions/${encodeURIComponent(sessionId)}/cancel`);
  }

  async checkProviderQuotas(mode: RefreshMode = 'visible'): Promise<ProviderQuota[]> {
    if (!this.isDesktop) return [];
    return this.policyRequest<ProviderQuota[]>('GET', `/api/providers/quotas?mode=${mode}`);
  }

  startGrokOAuth(providerId: string): Promise<GrokOAuthFlowStatus> {
    return this.requestJson(
      'POST', `/api/providers/${encodeURIComponent(providerId)}/oauth/start`,
      undefined, AbortSignal.timeout(15000)
    );
  }

  getGrokOAuthStatus(providerId: string): Promise<GrokOAuthFlowStatus> {
    return this.requestJson(
      'GET', `/api/providers/${encodeURIComponent(providerId)}/oauth/status`,
      undefined, AbortSignal.timeout(8000)
    );
  }

  logoutGrokOAuth(providerId: string): Promise<void> {
    return this.requestJson(
      'POST', `/api/providers/${encodeURIComponent(providerId)}/oauth/logout`,
      undefined, AbortSignal.timeout(15000)
    );
  }

  async saveGrokApiKey(providerId: string, apiKey: string): Promise<BackendHealth> {
    const health = await this.requestJson<Omit<BackendHealth, 'checked_at'>>(
      'PUT', `/api/providers/${encodeURIComponent(providerId)}/api-key`, { api_key: apiKey }
    );
    return { ...health, checked_at: new Date().toISOString() };
  }

  clearGrokApiKey(providerId: string): Promise<void> {
    return this.requestJson('DELETE', `/api/providers/${encodeURIComponent(providerId)}/api-key`);
  }

  async checkProviderHealth(provider: ProviderProfile): Promise<BackendHealth> {
    const checked_at = new Date().toISOString();
    if (this.isDesktop) {
      const h = await this.policyRequest<{
        reachable: boolean;
        authenticated: boolean | null;
        version: string | null;
        message: string | null;
      }>('POST', `/api/providers/${encodeURIComponent(provider.id)}/health`);
      return { ...h, checked_at };
    }
    return {
      ...provider.health,
      reachable: false,
      message: 'Launch Cockpit desktop app to probe local CLIs',
      checked_at
    };
  }

  async refreshProviderModels(providerId: string): Promise<ModelSpec[] | null> {
    if (!this.isDesktop) return null;
    const rows = await this.policyRequest<
      Array<{
        provider_id: string;
        model_id: string;
        display_name: string;
        context_window: number | null;
        supports_reasoning: boolean | null;
        effort_levels?: ReasoningEffort[] | null;
      }>
    >('POST', `/api/providers/${encodeURIComponent(providerId)}/models/refresh`);
    return rows.map((r) => ({
      provider_id: r.provider_id,
      model_id: r.model_id,
      display_name: r.display_name,
      context_window: r.context_window,
      supports_reasoning: Boolean(r.supports_reasoning),
      supports_attachments: true,
      ...(r.effort_levels?.length ? { effort_levels: r.effort_levels } : {})
    }));
  }

  async updateProviderConfig(
    providerId: string,
    patch: {
      display_name?: string;
      enabled?: boolean;
      transport?: string;
      billing_mode?: string;
      binary?: string;
      base_url?: string;
      api_key_env?: string;
      api_key_file?: string;
      default_effort?: string;
      model_catalog?: string[];
      credits_balance_usd?: number | null;
      input_price_per_mtok?: number | null;
      output_price_per_mtok?: number | null;
      timeouts?: DeadlineConfig | null;
      tool_limits?: ToolLimitPolicy | null;
    }
  ): Promise<void> {
    if (!this.isDesktop) return;
    if (!allowedConfig({ id: providerId, ...patch })) throw Error(selectionError);
    const wirePatch: Record<string, unknown> = { ...patch };
    // Negative sentinel clears optional numeric fields on the Rust side.
    if (patch.credits_balance_usd === null) wirePatch.credits_balance_usd = -1;
    if (patch.input_price_per_mtok === null) wirePatch.input_price_per_mtok = -1;
    if (patch.output_price_per_mtok === null) wirePatch.output_price_per_mtok = -1;
    await this.policyRequest<void>(
      'PATCH',
      `/api/providers/${encodeURIComponent(providerId)}`,
      wirePatch
    );
  }

  async removeProvider(providerId: string): Promise<void> {
    if (!this.isDesktop) return;
    await this.requestJson<void>('DELETE', `/api/providers/${encodeURIComponent(providerId)}`);
  }

  async listWorkflows(workspaceId?: string | null): Promise<WorkflowSummary[]> {
    if (!this.isDesktop) return [];
    const qs = workspaceId ? `?workspace_id=${encodeURIComponent(workspaceId)}` : '';
    return await this.requestJson<WorkflowSummary[]>('GET', `/api/workflows${qs}`);
  }

  async getWorkflow(
    workflowId: string,
    opts?: { scope?: 'global' | 'workspace' | string; workspaceId?: string | null }
  ): Promise<WorkflowDetail> {
    const params = new URLSearchParams();
    if (opts?.scope) params.set('scope', opts.scope);
    if (opts?.workspaceId) params.set('workspace_id', opts.workspaceId);
    const qs = params.toString() ? `?${params.toString()}` : '';
    return await this.requestJson<WorkflowDetail>(
      'GET',
      `/api/workflows/${encodeURIComponent(workflowId)}${qs}`
    );
  }

  async saveWorkflow(
    workflowId: string,
    payload: {
      create_only?: boolean;
      source_toml?: string;
      scope: 'global' | 'workspace' | string;
      workspace_id?: string | null;
      definition?: WorkflowDefinition;
      raw_toml?: string;
    }
  ): Promise<WorkflowDetail> {
    checkWorkflow(payload.definition);
    return await this.policyRequest<WorkflowDetail>(
      'PUT',
      `/api/workflows/${encodeURIComponent(workflowId)}`,
      payload
    );
  }

  async deleteWorkflow(
    workflowId: string,
    opts?: { scope?: 'global' | 'workspace' | string; workspaceId?: string | null }
  ): Promise<void> {
    const params = new URLSearchParams();
    if (opts?.scope) params.set('scope', opts.scope);
    if (opts?.workspaceId) params.set('workspace_id', opts.workspaceId);
    const qs = params.toString() ? `?${params.toString()}` : '';
    await this.requestJson<void>(
      'DELETE',
      `/api/workflows/${encodeURIComponent(workflowId)}${qs}`
    );
  }

  async validateWorkflow(payload: {
    source_toml?: string;
    definition?: WorkflowDefinition;
    raw_toml?: string;
    base_provider?: string | null;
  }): Promise<WorkflowValidateResult> {
    checkWorkflow(payload.definition);
    requirePins(payload.base_provider);
    return await this.policyRequest<WorkflowValidateResult>(
      'POST',
      '/api/workflows/validate',
      payload
    );
  }

  async listTriggers(): Promise<TriggerSummary[]> {
    if (!this.isDesktop) return [];
    return await this.requestJson<TriggerSummary[]>('GET', '/api/triggers');
  }

  async getTrigger(triggerId: string): Promise<TriggerDetail> {
    return await this.requestJson<TriggerDetail>(
      'GET',
      `/api/triggers/${encodeURIComponent(triggerId)}`
    );
  }

  async saveTrigger(
    triggerId: string,
    payload: {
      create_only?: boolean;
      source_toml?: string;
      title?: string | null;
      workflow_id?: string | null;
      trigger?: TriggerDef;
      raw_toml?: string;
    }
  ): Promise<TriggerDetail> {
    requirePins(payload.trigger?.provider, payload.trigger?.model);
    return await this.policyRequest<TriggerDetail>(
      'PUT',
      `/api/triggers/${encodeURIComponent(triggerId)}`,
      payload
    );
  }

  async deleteTrigger(triggerId: string): Promise<void> {
    await this.requestJson<void>('DELETE', `/api/triggers/${encodeURIComponent(triggerId)}`);
  }

  async tickTrigger(triggerId: string): Promise<TriggerTickOutcome> {
    return await this.policyRequest<TriggerTickOutcome>(
      'POST',
      `/api/triggers/${encodeURIComponent(triggerId)}/tick`
    );
  }

  async listSkills(workspaceId?: string | null): Promise<SkillSummary[]> {
    if (!this.isDesktop) return [];
    const qs = workspaceId ? `?workspace_id=${encodeURIComponent(workspaceId)}` : '';
    return await this.requestJson<SkillSummary[]>('GET', `/api/skills${qs}`);
  }

  async updateSkillDirs(
    skillDirs: string[],
    workspaceId?: string | null
  ): Promise<SkillSummary[]> {
    if (!this.isDesktop) return [];
    return await this.requestJson<SkillSummary[]>('PUT', '/api/config/skill-dirs', {
      skill_dirs: skillDirs,
      workspace_id: workspaceId ?? null
    });
  }

  async localRunsSince(since: number) {
    type Changes = { revision: number; runs: LocalRun[] | null };
    const result = await this.requestJson<Changes | LocalRun[]>('GET',
      `/api/local-runs?since=${since}`, undefined, AbortSignal.timeout(15000));
    // A daemon without conditional list support ignores the query.
    return Array.isArray(result) ? { revision: 0, runs: result } : result;
  }

  listLocalRuns() {
    return this.requestJson<LocalRun[]>('GET', '/api/local-runs', undefined, AbortSignal.timeout(15000));
  }

  async previewLocalRun(request: LocalRunRequest) {
    requirePins(request.provider_id, request.model_id);
    return this.policyRequest<LocalRunPreview>('POST', '/api/local-runs/preview', request, AbortSignal.timeout(30000));
  }

  async startLocalRun(preview: LocalRunPreview, key: string) {
    const { request, digest } = preview;
    requirePins(request.provider_id, request.model_id);
    requirePins(preview.provider_id, preview.model_id);
    for (const step of preview.models ?? []) requirePins(step.provider_id, step.model_id);
    return this.policyRequest<LocalRun>('POST', '/api/local-runs', { request, digest, key }, AbortSignal.timeout(30000));
  }

  controlLocalRun(id: string, action: RunAction) {
    const path = `/api/local-runs/${encodeURIComponent(id)}/${action}`;
    if (action === 'resume') return this.policyRequest<LocalRun>('POST', path, undefined, AbortSignal.timeout(15000));
    return this.requestJson<LocalRun>('POST', path, undefined, AbortSignal.timeout(15000));
  }

  runSummaries(active: boolean, cursor?: string | null) {
    const params = new URLSearchParams({ limit: '100' });
    if (active) params.set('active', 'true');
    if (cursor) params.set('cursor', cursor);
    return this.requestJson<RunSummaryPage>('GET', `/api/run-summaries?${params}`, undefined, AbortSignal.timeout(15000));
  }

  getWorkflowRun(id: string) {
    return this.requestJson<WorkflowRun>('GET', `/api/runs/${encodeURIComponent(id)}`, undefined, AbortSignal.timeout(15000));
  }

  async listWorkflowRuns(): Promise<WorkflowRun[]> {
    return this.requestJson<WorkflowRun[]>('GET', '/api/runs', undefined, AbortSignal.timeout(30000));
  }

  async startWorkflowRun(params: {
    sessionId: string;
    workspaceId: string;
    expectedScope?: string;
    expectedDefinitionSha256?: string;
    lockProvider?: boolean;
    workflowId: string;
    providerId: string;
    modelId: string;
    userGoal: string;
    payload?: unknown;
    reasoningEffort?: ReasoningEffort | null;
    checkCommands?: Record<string, string>;
    skipChecks?: string[];
  }): Promise<WorkflowRun> {
    requirePins(params.providerId, params.modelId);
    return await this.policyRequest<WorkflowRun>('POST', '/api/runs', {
      session_id: params.sessionId,
      workspace_id: params.workspaceId,
      expected_scope: params.expectedScope,
      expected_definition_sha256: params.expectedDefinitionSha256,
      lock_provider: params.lockProvider ?? false,
      workflow_id: params.workflowId,
      provider_id: params.providerId,
      model_id: params.modelId,
      user_goal: params.userGoal,
      payload: params.payload,
      reasoning_effort: params.reasoningEffort ?? null,
      check_commands: params.checkCommands ?? {},
      skip_checks: params.skipChecks ?? []
    });
  }

  async decideGate(
    runId: string,
    gateId: string,
    gateRevision: number,
    decision: GateDecisionPayload
  ): Promise<WorkflowRun> {
    const body: Record<string, unknown> = {
      gate_revision: gateRevision,
      action: decision.action,
      note: 'note' in decision ? (decision.note ?? null) : null
    };
    if (decision.action === 'approve') {
      if (decision.choice !== undefined && decision.choice !== null) {
        body.choice = decision.choice;
      }
      if (decision.drafts !== undefined && decision.drafts !== null) {
        body.drafts = decision.drafts;
      }
      if (decision.items !== undefined && decision.items !== null) {
        body.items = decision.items;
      }
    }
    const path = `/api/runs/${encodeURIComponent(runId)}/gates/${encodeURIComponent(gateId)}`;
    if (decision.action === 'abort') return this.requestJson<WorkflowRun>('POST', path, body, AbortSignal.timeout(15000));
    return this.policyRequest<WorkflowRun>('POST', path, body, AbortSignal.timeout(15000));
  }

  async readStepArtifact(step: WorkflowStepRun, file: string, signal: AbortSignal): Promise<string> {
    const parts = ['steps', step.step_id, `attempt-${step.attempt}`, ...file.replaceAll('\\', '/').split('/')];
    if (parts.some((p) => !p || p === '.' || p === '..')) throw new Error('Invalid artifact path.');
    const conn = await this.getConnection();
    if (!conn) throw new Error('Cockpit daemon connection is not available.');
    const path = parts.map(encodeURIComponent).join('/');
    const resp = await fetch(`${conn.base_url}/api/runs/${encodeURIComponent(step.run_id)}/artifacts/${path}`, {
      headers: { Authorization: `Bearer ${conn.token}` },
      redirect: 'error',
      signal
    });
    if (!resp.ok) throw new Error('This output file is unavailable for this attempt.');
    const type = resp.headers.get('content-type') ?? '';
    if (!/^(text\/|application\/json)/i.test(type)) {
      await resp.body?.cancel();
      throw new Error('Preview is available for text, Markdown, logs and JSON.');
    }
    const limit = 256 * 1024;
    const reader = resp.body?.getReader();
    if (!reader) return '';
    const decoder = new TextDecoder();
    let text = '';
    let remaining = limit;
    while (true) {
      const { done, value } = await reader.read();
      if (done) return text + decoder.decode();
      if (value.length > remaining) {
        await reader.cancel();
        return text + decoder.decode(value.subarray(0, remaining)) + '\n… Preview limited to 256 KiB';
      }
      text += decoder.decode(value, { stream: true });
      remaining -= value.length;
    }
  }

  async fetchArtifactBlobUrl(apiPath: string): Promise<string | null> {
    if (!this.isDesktop) return null;
    const conn = await this.getConnection();
    if (!conn) return null;
    const isDaemonRelative = apiPath.startsWith('/');
    const isSameOrigin = apiPath.startsWith(`${conn.base_url}/`);
    if (!isDaemonRelative && !isSameOrigin) {
      return null;
    }
    const url = isDaemonRelative ? `${conn.base_url}${apiPath}` : apiPath;
    const resp = await fetch(url, {
      method: 'GET',
      headers: {
        Authorization: `Bearer ${conn.token}`
      }
    });
    if (!resp.ok) return null;
    const blob = await resp.blob();
    return URL.createObjectURL(blob);
  }

  async updateTimeouts(timeouts: TimeoutsConfig): Promise<TimeoutsConfig> {
    return await this.requestJson<TimeoutsConfig>('PUT', '/api/config/timeouts', timeouts);
  }

  async getToolLimits(): Promise<ToolLimitsConfig> {
    return await this.requestJson<ToolLimitsConfig>('GET', '/api/config/tool-limits');
  }

  async updateToolLimits(config: ToolLimitsConfig): Promise<ToolLimitsConfig> {
    return await this.requestJson<ToolLimitsConfig>('PUT', '/api/config/tool-limits', config);
  }

  async getCapabilities() {
    return this.requestJson<{
      capabilities?: { model_policy_v1?: boolean };
      providers: Record<string, BackendCapabilities>;
    }>('GET', '/api/capabilities', undefined, AbortSignal.timeout(8000));
  }

  async listPermissionProfiles(): Promise<{
    profiles: Record<string, PermissionProfile>;
    default_profile: string | null;
  }> {
    return await this.requestJson('GET', '/api/permissions/profiles');
  }

  async savePermissionProfiles(payload: {
    profiles?: Record<string, PermissionProfile>;
    delete?: string[];
    default_profile?: string | null;
  }): Promise<{
    profiles: Record<string, PermissionProfile>;
    default_profile: string | null;
  }> {
    return await this.requestJson('PUT', '/api/permissions/profiles', payload);
  }

  async getSessionPermissions(sessionId: string): Promise<SessionPermissionsResponse> {
    return await this.requestJson(
      'GET',
      `/api/sessions/${encodeURIComponent(sessionId)}/permissions`
    );
  }

  async updateSessionPermissions(
    sessionId: string,
    patch: { profile_name?: string | null; overrides?: PermissionOverride | null }
  ): Promise<SessionPermissionsResponse> {
    return await this.requestJson(
      'PUT',
      `/api/sessions/${encodeURIComponent(sessionId)}/permissions`,
      patch
    );
  }

  async clearSessionPermissions(sessionId: string): Promise<SessionPermissionsResponse> {
    return await this.requestJson(
      'DELETE',
      `/api/sessions/${encodeURIComponent(sessionId)}/permissions`
    );
  }

  async listDelegations(filter?: {
    parent_session_id?: string;
    milestone_id?: string;
    parent_delegation_id?: string;
    status?: string;
  }): Promise<DelegationNode[]> {
    if (!this.isDesktop) return [];
    const params = new URLSearchParams();
    if (filter?.parent_session_id) params.set('parent_session_id', filter.parent_session_id);
    if (filter?.milestone_id) params.set('milestone_id', filter.milestone_id);
    if (filter?.parent_delegation_id) params.set('parent_delegation_id', filter.parent_delegation_id);
    if (filter?.status) params.set('status', filter.status);
    const qs = params.toString() ? `?${params.toString()}` : '';
    return await this.requestJson<DelegationNode[]>('GET', `/api/delegations${qs}`);
  }

  async cancelDelegation(id: string): Promise<{ cancelled: DelegationNode[] }> {
    return await this.requestJson<{ cancelled: DelegationNode[] }>(
      'POST',
      `/api/delegations/${encodeURIComponent(id)}/cancel`
    );
  }

  async getContinuationPolicy(sessionId: string): Promise<ContinuationPolicy> {
    return await this.requestJson<ContinuationPolicy>(
      'GET',
      `/api/sessions/${encodeURIComponent(sessionId)}/continuation`
    );
  }

  async updateContinuationPolicy(
    sessionId: string,
    policy: ContinuationPolicyInput
  ): Promise<ContinuationPolicy> {
    return await this.requestJson<ContinuationPolicy>(
      'PUT',
      `/api/sessions/${encodeURIComponent(sessionId)}/continuation`,
      policy
    );
  }

  async listMilestones(workspaceId?: string | null): Promise<MilestoneSummary[]> {
    if (!this.isDesktop) return [];
    const qs = workspaceId ? `?workspace_id=${encodeURIComponent(workspaceId)}` : '';
    return await this.requestJson<MilestoneSummary[]>('GET', `/api/milestones${qs}`);
  }

  async createMilestone(payload: {
    workspace_id?: string | null;
    root_session_id?: string | null;
    title: string;
    budget?: MilestoneBudgetInput;
  }): Promise<MilestoneSummary> {
    return await this.requestJson<MilestoneSummary>('POST', '/api/milestones', payload);
  }

  private buildMilestoneUsageQuery(filter?: {
    provider_id?: string;
    model_id?: string;
    role_name?: string;
    stage?: string;
    attempt_status?: string;
    include_retries?: boolean;
  }): URLSearchParams {
    const params = new URLSearchParams();
    if (filter?.provider_id) params.set('provider_id', filter.provider_id);
    if (filter?.model_id) params.set('model_id', filter.model_id);
    if (filter?.role_name) params.set('role_name', filter.role_name);
    if (filter?.stage) params.set('stage', filter.stage);
    if (filter?.attempt_status) params.set('attempt_status', filter.attempt_status);
    if (filter?.include_retries !== undefined) {
      params.set('include_retries', String(filter.include_retries));
    }
    return params;
  }

  async getMilestoneUsage(
    milestoneId: string,
    filter?: {
      provider_id?: string;
      model_id?: string;
      role_name?: string;
      stage?: string;
      attempt_status?: string;
      include_retries?: boolean;
    }
  ): Promise<MilestoneUsageReport> {
    const params = this.buildMilestoneUsageQuery(filter);
    const qs = params.toString() ? `?${params.toString()}` : '';
    return await this.requestJson<MilestoneUsageReport>(
      'GET',
      `/api/milestones/${encodeURIComponent(milestoneId)}/usage${qs}`
    );
  }

  exportMilestoneUsageUrl(
    baseUrl: string,
    milestoneId: string,
    format: 'csv' | 'json',
    filter?: {
      provider_id?: string;
      model_id?: string;
      role_name?: string;
      stage?: string;
      attempt_status?: string;
      include_retries?: boolean;
    }
  ): string {
    const params = this.buildMilestoneUsageQuery(filter);
    params.set('format', format);
    return `${baseUrl.replace(/\/+$/, '')}/api/milestones/${encodeURIComponent(milestoneId)}/usage/export?${params.toString()}`;
  }

  async downloadMilestoneUsage(
    milestoneId: string,
    format: 'csv' | 'json',
    filter?: {
      provider_id?: string;
      model_id?: string;
      role_name?: string;
      stage?: string;
      attempt_status?: string;
      include_retries?: boolean;
    }
  ): Promise<string> {
    const conn = await this.getConnection();
    if (!conn) throw new Error('Cockpit daemon connection is not available.');
    const url = this.exportMilestoneUsageUrl(conn.base_url, milestoneId, format, filter);
    const resp = await fetch(url, {
      method: 'GET',
      headers: { Authorization: `Bearer ${conn.token}` }
    });
    if (!resp.ok) {
      throw new Error(`Export failed with HTTP ${resp.status}`);
    }
    return await resp.text();
  }

  async getMilestoneBudget(milestoneId: string): Promise<MilestoneBudgetSummary> {
    return await this.requestJson<MilestoneBudgetSummary>(
      'GET',
      `/api/milestones/${encodeURIComponent(milestoneId)}/budget`
    );
  }

  async updateMilestoneBudget(
    milestoneId: string,
    budget: MilestoneBudgetInput
  ): Promise<MilestoneBudgetSummary> {
    return await this.requestJson<MilestoneBudgetSummary>(
      'PUT',
      `/api/milestones/${encodeURIComponent(milestoneId)}/budget`,
      budget
    );
  }

  async requestBudgetExtension(
    milestoneId: string,
    payload: {
      requested_add_tokens?: number | null;
      requested_add_cost_usd?: number | null;
      requested_add_elapsed_secs?: number | null;
      reason?: string | null;
    }
  ): Promise<BudgetExtensionRequest> {
    return await this.requestJson<BudgetExtensionRequest>(
      'POST',
      `/api/milestones/${encodeURIComponent(milestoneId)}/budget/extend`,
      payload
    );
  }

  async decideBudgetExtension(
    milestoneId: string,
    extensionId: string,
    approved: boolean
  ): Promise<{ extension: BudgetExtensionRequest; budget: MilestoneBudgetSummary | null }> {
    return await this.requestJson<{ extension: BudgetExtensionRequest; budget: MilestoneBudgetSummary | null }>(
      'POST',
      `/api/milestones/${encodeURIComponent(milestoneId)}/budget/extensions/${encodeURIComponent(extensionId)}`,
      { approved }
    );
  }

  async abortWorkflowRun(runId: string, note?: string | null): Promise<WorkflowRun> {
    return await this.requestJson<WorkflowRun>(
      'POST',
      `/api/runs/${encodeURIComponent(runId)}/abort`,
      {
        note: note ?? null
      },
      AbortSignal.timeout(15000)
    );
  }

  async resumeWorkflowRun(runId: string, confirmUnknown = false): Promise<WorkflowRun> {
    return await this.policyRequest<WorkflowRun>(
      'POST',
      `/api/runs/${encodeURIComponent(runId)}/resume`,
      {
        confirm_unknown: confirmUnknown
      },
      AbortSignal.timeout(15000)
    );
  }
}

export const transport = new CockpitTransport();
