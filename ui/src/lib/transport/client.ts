import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { INITIAL_QUOTAS } from '$lib/data/seed';
import type {
  ApprovalPolicy,
  AttachmentItem,
  BackendHealth,
  GateDecisionPayload,
  InstructionDoc,
  Mode,
  ModelSpec,
  ProviderProfile,
  ProviderQuota,
  ReasoningEffort,
  SkillSummary,
  TurnEvent,
  WorkflowRun,
  WorkflowStepRun,
  WorkflowSummary,
  WorkspaceSnapshot
} from '$lib/types/cockpit';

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
  content_md: string;
  reasoning_md: string | null;
  attachments_json: string;
  stop_reason: string | null;
  created_at: string;
  tool_invocations: RustToolInvocationRecord[];
  usage: RustUsageEventRecord | null;
}

export interface RustSessionRecord {
  id: string;
  workspace_id: string | null;
  mode: Mode;
  title: string;
  active_provider: string | null;
  active_model: string | null;
  status: 'idle' | 'streaming' | 'error';
  created_at: string;
  updated_at: string;
  messages: RustMessageRecord[];
  bindings: RustSessionBindingRecord[];
}

export interface RustProviderBootstrap {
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
  }>;
}

export interface BootstrapPayload {
  workspaces: RustWorkspaceRecord[];
  sessions: RustSessionRecord[];
  usage_events: RustUsageEventRecord[];
  providers: RustProviderBootstrap[];
  quotas: ProviderQuota[];
  workflows: WorkflowSummary[];
  workflow_runs: WorkflowRun[];
  skill_dirs: string[];
  skills: SkillSummary[];
}

export type RustWorkflowEvent =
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
}

export interface StreamController {
  cancel: () => void;
}

export class CockpitTransport {
  readonly isDesktop: boolean;

  constructor() {
    this.isDesktop = typeof window !== 'undefined' && isTauri();
  }

  async bootstrap(): Promise<BootstrapPayload | null> {
    if (!this.isDesktop) return null;
    return await invoke<BootstrapPayload>('bootstrap_state');
  }

  async subscribeTurnEvents(
    onEnvelope: (env: TurnEventEnvelope) => void
  ): Promise<() => void> {
    if (!this.isDesktop) return () => {};
    return await listen<TurnEventEnvelope | TurnEvent>('cockpit://turn-event', ({ payload }) => {
      if ('event' in payload && 'session_id' in payload && 'message_id' in payload) {
        onEnvelope(payload as TurnEventEnvelope);
      }
    });
  }

  async subscribeWorkflowEvents(
    onEvent: (event: RustWorkflowEvent) => void
  ): Promise<() => void> {
    if (!this.isDesktop) return () => {};
    return await listen<RustWorkflowEvent>('cockpit://workflow-event', ({ payload }) => {
      if (payload && typeof payload === 'object' && 'type' in payload) {
        onEvent(payload);
      }
    });
  }

  async createSession(args: {
    workspace_id: string | null;
    mode: Mode;
    title: string;
    active_provider: string | null;
    active_model: string | null;
  }): Promise<RustSessionRecord | null> {
    if (!this.isDesktop) return null;
    return await invoke<RustSessionRecord>('create_session', {
      workspaceId: args.workspace_id,
      mode: args.mode,
      title: args.title,
      activeProvider: args.active_provider,
      activeModel: args.active_model
    });
  }

  async renameSession(sessionId: string, title: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('rename_session', { sessionId, title });
  }

  async deleteSession(sessionId: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('delete_session', { sessionId });
  }

  async updateSessionModel(sessionId: string, providerId: string, modelId: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('update_session_model', { sessionId, providerId, modelId });
  }

  async updateSessionMode(
    sessionId: string,
    mode: Mode,
    workspaceId: string | null
  ): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('update_session_mode', { sessionId, mode, workspaceId });
  }

  async upsertWorkspace(args: {
    name: string;
    root_path: string;
    default_provider?: string | null;
    default_model?: string | null;
  }): Promise<RustWorkspaceRecord | null> {
    if (!this.isDesktop) return null;
    return await invoke<RustWorkspaceRecord>('upsert_workspace', {
      name: args.name,
      rootPath: args.root_path,
      defaultProvider: args.default_provider ?? null,
      defaultModel: args.default_model ?? null
    });
  }

  async inspectWorkspace(workspaceId: string): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await invoke<WorkspaceSnapshot>('inspect_workspace', { workspaceId });
  }

  async saveWikiPage(
    workspaceId: string,
    slug: string,
    content: string
  ): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await invoke<WorkspaceSnapshot>('save_wiki_page', { workspaceId, slug, content });
  }

  async deleteWikiPage(workspaceId: string, slug: string): Promise<WorkspaceSnapshot | null> {
    if (!this.isDesktop) return null;
    return await invoke<WorkspaceSnapshot>('delete_wiki_page', { workspaceId, slug });
  }

  async saveGlobalInstruction(
    filename: 'AGENTS.md' | 'CLAUDE.md',
    content: string,
    workspaceId?: string | null
  ): Promise<InstructionDoc[] | null> {
    if (!this.isDesktop) return null;
    return await invoke<InstructionDoc[]>('save_global_instruction', {
      filename,
      content,
      workspaceId: workspaceId ?? null
    });
  }

  async invalidateBinding(bindingId: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('invalidate_binding', { bindingId });
  }

  async sendDesktopTurn(params: SendTurnParams): Promise<SendTurnAck> {
    return await invoke<SendTurnAck>('send_turn', {
      args: {
        session_id: params.sessionId,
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
      }
    });
  }

  async cancelDesktopTurn(sessionId: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('cancel_turn', { sessionId });
  }

  streamDesktopMockTurn(onEvent: (event: TurnEvent) => void): StreamController {
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    if (!this.isDesktop) {
      onEvent({
        type: 'turn_error',
        code: 'desktop_required',
        message: 'Launch the Cockpit desktop app to invoke local CLIs.',
        retryable: false
      });
      return { cancel: () => {} };
    }

    const start = async () => {
      try {
        unlisten = await listen<TurnEvent>('cockpit://turn-event', ({ payload }) => {
          if (cancelled || 'event' in payload) return;
          onEvent(payload);
          if (payload.type === 'turn_complete' || payload.type === 'turn_error') {
            unlisten?.();
            unlisten = undefined;
          }
        });
        if (cancelled) {
          unlisten?.();
          return;
        }
        await invoke('stream_mock_turn');
      } catch (error: unknown) {
        unlisten?.();
        if (!cancelled) {
          onEvent({
            type: 'turn_error',
            code: 'ipc_error',
            message: String(error),
            retryable: true
          });
        }
      }
    };
    void start();

    return {
      cancel: () => {
        cancelled = true;
        unlisten?.();
        unlisten = undefined;
      }
    };
  }

  async checkProviderQuotas(): Promise<ProviderQuota[]> {
    if (this.isDesktop) {
      try {
        return await invoke<ProviderQuota[]>('check_provider_quotas');
      } catch {
        // Fallback below
      }
    }
    const checked_at = new Date().toISOString();
    return INITIAL_QUOTAS.map((q) => ({ ...q, checked_at }));
  }

  async checkProviderHealth(provider: ProviderProfile): Promise<BackendHealth> {
    const checked_at = new Date().toISOString();
    if (this.isDesktop) {
      const h = await invoke<{
        reachable: boolean;
        authenticated: boolean | null;
        version: string | null;
        message: string | null;
      }>('check_provider_health', { providerId: provider.id });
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
    const rows = await invoke<
      Array<{
        provider_id: string;
        model_id: string;
        display_name: string;
        context_window: number | null;
        supports_reasoning: boolean | null;
      }>
    >('refresh_provider_models', { providerId });
    return rows.map((r) => ({
      provider_id: r.provider_id,
      model_id: r.model_id,
      display_name: r.display_name,
      context_window: r.context_window,
      supports_reasoning: Boolean(r.supports_reasoning),
      supports_attachments: true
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
    }
  ): Promise<void> {
    if (!this.isDesktop) return;
    const wirePatch: Record<string, unknown> = { ...patch };
    // Negative sentinel clears optional numeric fields on the Rust side.
    if (patch.credits_balance_usd === null) wirePatch.credits_balance_usd = -1;
    if (patch.input_price_per_mtok === null) wirePatch.input_price_per_mtok = -1;
    if (patch.output_price_per_mtok === null) wirePatch.output_price_per_mtok = -1;
    await invoke('update_provider_config', { providerId, patch: wirePatch });
  }

  async removeProvider(providerId: string): Promise<void> {
    if (!this.isDesktop) return;
    await invoke('remove_provider', { providerId });
  }

  async listWorkflows(): Promise<WorkflowSummary[]> {
    if (!this.isDesktop) return [];
    return await invoke<WorkflowSummary[]>('list_workflows');
  }

  async listSkills(workspaceId?: string | null): Promise<SkillSummary[]> {
    if (!this.isDesktop) return [];
    return await invoke<SkillSummary[]>('list_skills', {
      workspaceId: workspaceId ?? null
    });
  }

  async updateSkillDirs(
    skillDirs: string[],
    workspaceId?: string | null
  ): Promise<SkillSummary[]> {
    if (!this.isDesktop) return [];
    return await invoke<SkillSummary[]>('update_skill_dirs', {
      skillDirs,
      workspaceId: workspaceId ?? null
    });
  }

  async startWorkflowRun(params: {
    sessionId: string;
    workflowId: string;
    providerId: string;
    modelId: string;
    userGoal: string;
    reasoningEffort?: ReasoningEffort | null;
    checkCommands?: Record<string, string>;
    skipChecks?: string[];
  }): Promise<WorkflowRun> {
    return await invoke<WorkflowRun>('start_workflow_run', {
      args: {
        session_id: params.sessionId,
        workflow_id: params.workflowId,
        provider_id: params.providerId,
        model_id: params.modelId,
        user_goal: params.userGoal,
        reasoning_effort: params.reasoningEffort ?? null,
        check_commands: params.checkCommands ?? {},
        skip_checks: params.skipChecks ?? []
      }
    });
  }

  async decideGate(runId: string, decision: GateDecisionPayload): Promise<WorkflowRun> {
    return await invoke<WorkflowRun>('decide_gate', { runId, decision });
  }

  async abortWorkflowRun(runId: string, note?: string | null): Promise<WorkflowRun> {
    return await invoke<WorkflowRun>('abort_workflow_run', {
      runId,
      note: note ?? null
    });
  }

  async resumeWorkflowRun(runId: string): Promise<WorkflowRun> {
    return await invoke<WorkflowRun>('resume_workflow_run', { runId });
  }
}

export const transport = new CockpitTransport();
