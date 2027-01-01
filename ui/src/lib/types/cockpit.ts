// Exact TypeScript mirrors of cockpit-core Rust contracts (crates/cockpit-core/src/backend.rs)
// plus frontend domain models matching migrations/001_initial.sql.

export type UsageGranularity = 'exact_tokens' | 'estimated_only' | 'none';
export type Mode = 'chat' | 'work';
export type ApprovalPolicy = 'manual' | 'yolo';
export type ReasoningEffort = 'low' | 'medium' | 'high' | 'xhigh';
export type UsageSource = 'exact' | 'estimated' | 'unavailable';
export type ActiveView = 'chat' | 'usage' | 'providers' | 'workflows' | 'runs';
export type RightDrawerTab = 'subagents' | 'memory';
export type ThemePreference = 'dark' | 'light' | 'system';
export type BillingMode = 'subscription' | 'payg' | 'local';

export type TimeoutKind = 'inactivity' | 'total';
export type ToolLimitBehavior = 'final_synthesis' | 'fail' | 'warn_only';

export interface ToolLimitPolicy {
  max_rounds?: number | null;
  on_limit?: ToolLimitBehavior | null;
}

export interface ToolLimitsConfig {
  default_max_rounds: number;
  board_consultation_max_rounds: number;
  swarm_worker_max_rounds: number;
  swarm_verifier_max_rounds: number;
  on_limit: ToolLimitBehavior;
  require_explicit_worker_status: boolean;
  providers: Record<string, ToolLimitPolicy>;
}

export type WorkerStatus =
  | 'completed'
  | 'incomplete'
  | 'blocked'
  | 'tool_limit_reached'
  | 'unreported'
  | 'skipped_missing_prereqs'
  | 'failed';
export type TimeoutSource =
  | { kind: 'provider'; id: string }
  | { kind: 'board_consultation' }
  | { kind: 'swarm_planning' }
  | { kind: 'swarm_worker' }
  | { kind: 'swarm_verifier' }
  | { kind: 'workflow_step' };

export interface DeadlineConfig {
  inactivity_secs?: number | null;
  total_secs?: number | null;
}

export interface TimeoutsConfig {
  acp_prompt: DeadlineConfig;
  board_consultation: DeadlineConfig;
  swarm_planning: DeadlineConfig;
  swarm_worker: DeadlineConfig;
  swarm_verifier: DeadlineConfig;
  provider_default: DeadlineConfig;
  providers: Record<string, DeadlineConfig>;
}

export type PolicyAction = 'allow' | 'ask' | 'deny';

export interface SandboxCapabilities {
  enforces_filesystem_boundary: boolean;
  enforces_network_isolation: boolean;
  enforces_git_restrictions: boolean;
  enforces_shell_allowlist: boolean;
  enforces_protected_paths: boolean;
  limitations?: string[];
}

export interface PermissionProfile {
  name: string;
  description: string;
  workspace_read: PolicyAction;
  workspace_write: PolicyAction;
  workspace_delete_move: PolicyAction;
  out_of_workspace: PolicyAction;
  shell: PolicyAction;
  network: PolicyAction;
  external_mcp: PolicyAction;
  git_read: PolicyAction;
  git_write: PolicyAction;
  allowed_commands: string[];
  protected_paths: string[];
  strict_enforcement: boolean;
}

export interface PermissionOverride {
  workspace_read?: PolicyAction | null;
  workspace_write?: PolicyAction | null;
  workspace_delete_move?: PolicyAction | null;
  out_of_workspace?: PolicyAction | null;
  shell?: PolicyAction | null;
  network?: PolicyAction | null;
  external_mcp?: PolicyAction | null;
  git_read?: PolicyAction | null;
  git_write?: PolicyAction | null;
  extra_allowed_commands?: string[];
  extra_protected_paths?: string[];
}

export interface SessionPermissionOverrideRecord {
  session_id: string;
  profile_name: string | null;
  overrides: PermissionOverride;
  updated_at: string;
}

export interface SessionPermissionsResponse {
  session_id: string;
  profile_name: string | null;
  effective_profile: PermissionProfile;
  overrides: PermissionOverride | null;
  updated_at: string | null;
}

export type RoleWorkspaceAccess = 'none' | 'read_only' | 'workspace_write';

export type DelegationKind =
  | 'consultation'
  | 'swarm'
  | 'swarm_worker'
  | 'swarm_verifier'
  | 'workflow_run';

export type DelegationStatus =
  | 'queued'
  | 'running'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'timed_out'
  | 'paused';

export interface DelegationNode {
  id: string;
  milestone_id: string | null;
  parent_session_id: string | null;
  parent_delegation_id: string | null;
  child_session_id: string | null;
  kind: DelegationKind;
  role_name: string | null;
  stage: string | null;
  depth: number;
  status: DelegationStatus;
  timeout_kind: string | null;
  timeout_source: string | null;
  partial_output: string | null;
  result_summary: string | null;
  error_message: string | null;
  worker_status?: WorkerStatus | null;
  missing_prerequisites?: string[];
  continuation_claimed: boolean;
  created_at: string;
  updated_at: string;
  completed_at: string | null;
}

export interface ContinuationPolicyInput {
  enabled: boolean;
  max_iterations: number;
  max_duration_secs: number;
  max_tokens: number | null;
  max_cost_usd: number | null;
  max_consecutive_failures: number;
  pause_on_human_decision: boolean;
}

export interface ContinuationPolicy extends ContinuationPolicyInput {
  session_id: string;
  iterations_used: number;
  consecutive_failures: number;
  started_at: string | null;
  updated_at: string;
}

export interface VerifierCoverage {
  complete: boolean;
  inspected_files: string[];
  omitted_files: string[];
  warnings?: string[];
  reason?: string | null;
}

export type NotificationKind =
  | 'completion'
  | 'failure'
  | 'approval_request'
  | 'budget_warning'
  | 'budget_exhausted';

export interface DaemonNotificationEvent {
  id: string;
  kind: NotificationKind;
  severity: 'info' | 'warning' | 'error';
  title: string;
  body: string;
  session_id?: string | null;
  delegation_id?: string | null;
  milestone_id?: string | null;
  timestamp: string;
}

export interface DaemonDelegationEvent {
  action: string;
  delegation: DelegationNode;
  timestamp: string;
}

export type MilestoneStatus = 'active' | 'completed' | 'paused' | 'cancelled';
export type AttemptStatus = 'completed' | 'failed' | 'cancelled' | 'timed_out';
export type MilestoneBillingMode = 'measured_payg' | 'subscription' | 'local' | 'unavailable';
export type UnavailableTelemetryPolicy = 'allow_with_warning' | 'estimate_conservative' | 'block';

export interface MilestoneSummary {
  id: string;
  workspace_id: string | null;
  root_session_id: string | null;
  title: string;
  status: MilestoneStatus;
  created_at: string;
  updated_at: string;
}

export interface MilestoneUsageEntry {
  id: string;
  milestone_id: string;
  delegation_id: string | null;
  parent_delegation_id: string | null;
  session_id: string | null;
  message_id: string | null;
  provider_id: string;
  model_id: string;
  role_name: string;
  stage: string;
  attempt_status: AttemptStatus;
  is_retry: boolean;
  billing_mode: MilestoneBillingMode;
  usage_available: boolean;
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  estimated_cost_usd: number | null;
  duration_ms: number;
  created_at: string;
}

export interface RoleModelBreakdownRow {
  role_name: string;
  model_id: string;
  provider_id: string;
  calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  reasoning_tokens: number;
  measured_cost_usd: number;
  estimated_cost_usd: number;
  total_cost_usd: number;
  duration_ms: number;
  retries: number;
  missing_usage_calls: number;
  subscription_calls: number;
  local_calls: number;
}

export interface UsageBucketRow {
  key: string;
  calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  reasoning_tokens: number;
  total_tokens: number;
  measured_cost_usd: number;
  estimated_cost_usd: number;
  total_cost_usd: number;
  duration_ms: number;
  retries: number;
  missing_usage_calls: number;
  subscription_calls: number;
  local_calls: number;
}

export interface MilestoneUsageTotals {
  calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  reasoning_tokens: number;
  total_tokens: number;
  measured_cost_usd: number;
  estimated_cost_usd: number;
  total_cost_usd: number;
  duration_ms: number;
  retries: number;
  missing_usage_calls: number;
  subscription_calls: number;
  local_calls: number;
  completed_calls: number;
  failed_calls: number;
  cancelled_calls: number;
  timed_out_calls: number;
}

export interface MilestoneUsageReport {
  milestone: MilestoneSummary;
  totals: MilestoneUsageTotals;
  by_role_model: RoleModelBreakdownRow[];
  by_provider: UsageBucketRow[];
  by_stage: UsageBucketRow[];
  by_status: UsageBucketRow[];
  entries: MilestoneUsageEntry[];
}

export interface MilestoneBudgetInput {
  max_tokens: number | null;
  max_cost_usd: number | null;
  max_elapsed_secs: number | null;
  warning_threshold_pct: number;
  stop_threshold_pct: number;
  unavailable_telemetry_policy: UnavailableTelemetryPolicy;
}

export interface BudgetExtensionRequest {
  id: string;
  milestone_id: string;
  requested_add_tokens: number | null;
  requested_add_cost_usd: number | null;
  requested_add_elapsed_secs: number | null;
  status: 'pending' | 'approved' | 'denied';
  reason: string | null;
  decided_at: string | null;
  created_at: string;
}

export interface MilestoneBudgetSummary {
  milestone_id: string;
  inherited_from_milestone_id: string | null;
  max_tokens: number | null;
  max_cost_usd: number | null;
  max_elapsed_secs: number | null;
  warning_threshold_pct: number;
  stop_threshold_pct: number;
  unavailable_telemetry_policy: UnavailableTelemetryPolicy;
  spent_tokens: number;
  spent_cost_usd: number;
  elapsed_secs: number;
  active_reserved_tokens: number;
  active_reserved_cost_usd: number;
  pending_extensions: BudgetExtensionRequest[];
  exhausted: boolean;
  warning_emitted: boolean;
  missing_telemetry_count: number;
  started_at: string | null;
  updated_at: string;
}

export interface BackendCapabilities {
  supports_resume: boolean;
  supports_streaming: boolean;
  supports_native_tools: boolean;
  supports_mcp_injection: boolean;
  supports_attachments: boolean;
  supports_tool_disable: boolean;
  supports_readonly_sandbox: boolean;
  supports_guarded_failure_isolation?: boolean;
  usage_granularity: UsageGranularity;
  sandbox?: SandboxCapabilities;
}

export interface BackendHealth {
  stale?: boolean;
  models_stale?: boolean;
  reachable: boolean;
  authenticated: boolean | null;
  version: string | null;
  message: string | null;
  checked_at: string;
}

export interface GrokOAuthFlowStatus {
  state: 'idle' | 'pending' | 'succeeded' | 'failed';
  verification_uri: string | null;
  verification_uri_complete: string | null;
  user_code: string | null;
  expires_at_ms: number | null;
  error: string | null;
}

export interface ModelSpec {
  provider_id: string;
  model_id: string;
  display_name: string;
  context_window: number | null;
  supports_reasoning: boolean;
  supports_attachments?: boolean;
  effort_levels?: ReasoningEffort[];
  tag?: string;
}

export interface ProviderProfile {
  id: string;
  name: string;
  enabled: boolean;
  is_builtin?: boolean;
  accent: 'gemini' | 'codex' | 'opencode' | 'ollama' | 'grok';
  transport: string;
  billing_mode: BillingMode;
  available_transports?: Array<{
    id: string;
    label: string;
    note: string;
    deferred?: boolean;
  }>;
  binary?: string;
  base_url?: string;
  api_key_env?: string;
  api_key_file?: string;
  default_effort?: ReasoningEffort;
  model_catalog?: string[];
  credits_balance_usd?: number | null;
  input_price_per_mtok?: number | null;
  output_price_per_mtok?: number | null;
  timeouts?: DeadlineConfig | null;
  tool_limits?: ToolLimitPolicy | null;
  capabilities: BackendCapabilities;
  health: BackendHealth;
  models: ModelSpec[];
}

export type TurnEvent =
  | { type: 'tool_approvals_changed' }
  | { type: 'session_bound'; provider_session_id: string }
  | { type: 'text_delta'; text: string }
  | { type: 'reasoning_delta'; text: string }
  | {
      type: 'tool_call_start';
      call_id: string;
      name: string;
      args_json: Record<string, unknown>;
      is_subagent: boolean;
    }
  | {
      type: 'tool_call_result';
      call_id: string;
      output: string;
      is_error: boolean;
      duration_ms: number | null;
    }
  | {
      type: 'usage_report';
      input: number | null;
      output: number | null;
      cache_read: number | null;
      cache_write: number | null;
      reasoning: number | null;
      raw_json?: Record<string, unknown> | null;
    }
  | { type: 'warning'; code: string; message: string }
  | { type: 'turn_complete'; stop_reason: string | null }
  | {
      type: 'turn_error';
      code: string;
      message: string;
      retryable: boolean;
      timeout_kind?: TimeoutKind | string | null;
      timeout_source?: string | null;
      partial_output?: string | null;
    };

export interface GitChange {
  status: 'M' | 'A' | 'D' | '??';
  path: string;
}

export interface WikiPage {
  slug: string;
  title: string;
  rel_path: string;
  content: string;
  bytes: number;
  exists_on_disk: boolean;
}

export interface InstructionDoc {
  scope: 'global' | 'project';
  label: string;
  path: string;
  content: string;
  bytes: number;
  editable: boolean;
}

export interface CodeIndexReport {
  enabled: boolean;
  persistent: boolean;
  auto_context: boolean;
  stats: {
    files: number;
    definitions: number;
    references: number;
    parsed: number;
    reused: number;
    partial: boolean;
    elapsed_ms: number;
  } | null;
  usage: {
    provider: string;
    model: string;
    status: string;
    turns: number;
    context_tokens_estimate: number;
    full_file_tokens_estimate: number;
    selection_ms: number;
    index_calls: number;
    other_read_calls: number;
    reported_turns: number;
    reported_input_tokens: number | null;
  }[];
}

export interface WorkspaceSnapshot {
  code_index?: CodeIndexReport;
  branch: string;
  git_changes: GitChange[];
  files: string[];
  wiki_pages: WikiPage[];
  instructions: InstructionDoc[];
  memory_sha256: string;
}

export interface Workspace {
  code_index?: CodeIndexReport;
  id: string;
  name: string;
  root_path: string;
  branch: string;
  default_provider: string;
  default_model: string;
  project_md: string;
  memory_md: string;
  memory_sha256: string;
  git_changes: GitChange[];
  indexed_files: string[];
  wiki_pages?: WikiPage[];
  instructions?: InstructionDoc[];
  created_at: string;
  last_opened_at: string;
}

export interface SessionBinding {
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

export interface AttachmentItem {
  id: string;
  name: string;
  path: string;
  kind: 'workspace_file' | 'image' | 'file';
  media_type?: string;
  size_bytes?: number;
}

export interface ToolInvocation {
  id: string;
  call_id: string;
  tool_name: string;
  is_subagent: boolean;
  status: 'running' | 'ok' | 'error' | 'timeout';
  args_json: Record<string, unknown>;
  result_text: string | null;
  is_error: boolean;
  started_at: string;
  ended_at: string | null;
  duration_ms: number | null;
  // Subagent fields (when is_subagent === true)
  target_provider?: string;
  target_model?: string;
  target_mode?: 'readonly' | 'work';
  target_provider_session_id?: string;
  prompt_text?: string;
  streaming_output?: string;
  files_modified?: string[];
  subagent_tools?: Array<{ name: string; summary: string; duration_ms?: number }>;
  usage?: MessageUsage | null;
  truncated?: boolean;
  source?: 'broker' | 'agy_native';
  timeout_kind?: string | null;
  timeout_source?: string | null;
  partial_output?: string | null;
  parent_call_id?: string | null;
  delegation_id?: string | null;
  depth?: number | null;
  stage?: string | null;
  worker_status?: WorkerStatus | null;
  missing_prerequisites?: string[];
}

export interface MessageUsage {
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  latency_ms: number | null;
  usage_source: UsageSource;
}

export interface MessageWarning {
  code: string;
  message: string;
}

export interface Message {
  id: string;
  session_id: string;
  seq: number;
  role: 'user' | 'assistant' | 'handoff';
  provider_id: string | null;
  transport_kind?: string | null;
  model_id: string | null;
  reasoning_effort?: ReasoningEffort | null;
  content_md: string;
  reasoning_md: string | null;
  reasoning_duration_ms?: number | null;
  attachments: AttachmentItem[];
  tool_invocations: ToolInvocation[];
  warnings: MessageWarning[];
  usage: MessageUsage | null;
  stop_reason: string | null;
  tool_limit_reached?: boolean;
  timeout_kind?: string | null;
  timeout_source?: string | null;
  created_at: string;
  handoff_meta?: {
    from_provider: string;
    from_model: string;
    to_provider: string;
    to_model: string;
    reused_binding: boolean;
    synced_from_seq: number;
  };
}

export interface Session {
  id: string;
  workspace_id: string | null;
  mode: Mode;
  approval_policy: ApprovalPolicy;
  permission_profile?: string | null;
  permission_overrides?: SessionPermissionOverrideRecord | null;
  title: string;
  active_provider: string;
  active_model: string;
  reasoning_effort: ReasoningEffort;
  status: 'idle' | 'streaming' | 'error';
  created_at: string;
  updated_at: string;
  messages: Message[];
  bindings: SessionBinding[];
}

export interface UsageEvent {
  id: string;
  session_id: string;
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
  usage_source: UsageSource;
  created_at: string;
}

export type QuotaWindowKind = 'five_hour' | 'weekly' | 'monthly';
export type QuotaStatus = 'available' | 'partial' | 'unavailable' | 'error';

export interface QuotaWindow {
  kind: QuotaWindowKind;
  label: string;
  used_percent: number | null;
  used_label: string | null;
  limit_label: string | null;
  resets_at: string | null;
  resets_in: string | null;
}

export interface ProviderQuota {
  provider_id: string;
  provider_name: string;
  billing_mode?: BillingMode;
  status: QuotaStatus;
  source: string;
  windows: QuotaWindow[];
  credit_units?: string | null;
  usage_usd_24h?: number | null;
  spend_usd?: number | null;
  credits_remaining_usd?: number | null;
  credits_total_usd?: number | null;
  checked_at: string;
  note: string | null;
}

export interface ToastNotice {
  id: string;
  tone: 'info' | 'success' | 'warning' | 'error';
  message: string;
}

export type WorkflowRunStatus =
  | 'running'
  | 'awaiting_decision'
  | 'completed'
  | 'aborted'
  | 'interrupted'
  | 'unknown';

export type WorkflowStepKind = 'skill' | 'gate' | 'check' | 'script' | 'count';

export type GateForm = 'approve' | 'pick_one' | 'edit_text' | 'triage_list';

export interface GateLink {
  label: string;
  url: string;
}

export interface GateImage {
  path: string;
  caption?: string | null;
  url?: string | null;
}

export interface GatePickOption {
  id: string;
  label: string;
  description?: string | null;
}

export interface GateEditDraft {
  id: string;
  title?: string | null;
  text: string;
  link?: string | null;
}

export interface GateTriageItem {
  id: string;
  title: string;
  body?: string | null;
  default?: string | null;
  link?: string | null;
  meta?: Record<string, unknown> | null;
  images?: GateImage[];
}

export interface GatePayload {
  summary?: string | null;
  links?: GateLink[];
  images?: GateImage[];
  options?: GatePickOption[];
  default?: string | null;
  drafts?: GateEditDraft[];
  choices?: string[];
  items?: GateTriageItem[];
}

export interface GateDraftAnswer {
  id: string;
  text: string;
}

export interface GateTriageAnswer {
  id: string;
  choice: string;
  note?: string | null;
}

export interface WorkflowStepSummary {
  id: string;
  title: string;
  kind: WorkflowStepKind | string;
  default_command?: string | null;
  skill?: string | null;
  provider_role?: string | null;
  sandbox?: SandboxPolicy;
  network?: boolean;
  skipped?: boolean;
}

export interface WorkflowSummary {
  native_workflow_providers?: string[];
  id: string;
  title: string;
  description: string;
  source: string;
  scope?: 'global' | 'workspace' | string;
  workspace_id?: string | null;
  step_count: number;
  gate_count: number;
  plan_approval?: {
    definition_sha256: string;
    before_first_write: boolean;
    enforces_definition_pin: boolean;
  } | null;
  has_auto_check: boolean;
  trigger_input_step?: string | null;
  steps: WorkflowStepSummary[];
}

export interface WorkflowStepRun {
  id: string;
  run_id: string;
  session_id: string;
  step_idx: number;
  step_id: string;
  step_title: string;
  step_kind: WorkflowStepKind;
  attempt: number;
  is_escalation: boolean;
  revise_to_step_id: string | null;
  status: string;
  gate_revision?: number;
  gate_form?: GateForm | null;
  gate_payload_json?: string | null;
  gate_answer_json?: string | null;
  artifact_dir?: string | null;
  side_effecting?: boolean;
  user_message_id: string | null;
  assistant_message_id: string | null;
  assistant_output_md?: string | null;
  assistant_provider_id?: string | null;
  assistant_model_id?: string | null;
  usage?: Pick<MessageUsage, 'input_tokens' | 'output_tokens' | 'cache_read_tokens' | 'reasoning_tokens' | 'usage_source'> | null;
  provider_session_id: string | null;
  decision: 'approved' | 'revise' | 'aborted' | null;
  decision_note: string | null;
  check_command: string | null;
  check_exit_code: number | null;
  check_output: string | null;
  started_at: string;
  ended_at: string | null;
}

export interface RunSummaryPage {
  runs: RunSummary[];
  next_cursor: string | null;
}

export type RunSummary = Pick<WorkflowRun,
  'id' | 'session_id' | 'workspace_id' | 'workflow_id' | 'workflow_title' | 'trigger_dedupe_key' |
  'status' | 'current_step_idx' | 'created_at' | 'updated_at' | 'completed_at'> & {
  current_step_id: string | null;
  revision: number;
  attempt_id: string | null;
};

export interface WorkflowRun {
  revision?: number;
  summary_only?: boolean;
  current_step_id?: string | null;
  id: string;
  session_id: string;
  workspace_id: string;
  workflow_id: string;
  workflow_title: string;
  definition_json: string;
  definition_sha256: string;
  user_goal: string;
  approved_plan_md: string | null;
  idempotency_key?: string | null;
  reasoning_effort?: string | null;
  run_dir?: string | null;
  worktree_path?: string | null;
  worktree_branch?: string | null;
  trigger_dedupe_key?: string | null;
  trigger_payload_json?: string | null;
  status: WorkflowRunStatus;
  current_step_idx: number;
  created_at: string;
  updated_at: string;
  completed_at: string | null;
  steps: WorkflowStepRun[];
}

export type GateDecisionPayload =
  | {
      action: 'approve';
      note?: string | null;
      choice?: string | null;
      drafts?: GateDraftAnswer[] | null;
      items?: GateTriageAnswer[] | null;
    }
  | { action: 'revise'; note: string }
  | { action: 'abort'; note?: string | null };

export interface SkillSummary {
  name: string;
  description: string;
  source: 'workspace' | 'user' | 'configured' | string;
  path: string;
}

export type SandboxPolicy = 'read_only' | 'workspace_write';

export type OutputSchema =
  | 'triage_items'
  | 'findings'
  | 'edit_drafts'
  | 'pick_options'
  | 'json_object'
  | 'markdown';

export interface OutputSpec {
  file: string;
  schema: OutputSchema;
}

export interface CountFilter {
  field: string;
  in?: string[] | null;
  equals?: unknown;
}

export interface GateSkipCondition {
  source: string;
  field: string;
  equals: unknown;
}

export type WorktreeCleanupPolicy = 'on_finish' | 'ttl' | 'keep';

export interface WorktreeSpec {
  enabled: boolean;
  base_ref?: string | null;
  fetch_before_create?: boolean;
  branch_prefix?: string | null;
  detached?: boolean;
  cleanup?: WorktreeCleanupPolicy | null;
  ttl_hours?: number | null;
  force_cleanup_dirty?: boolean;
  delete_branch_on_cleanup?: boolean;
}

export interface FailureHookDef {
  command: string;
  timeout_secs: number;
}

export interface TriggerDef {
  kind: string;
  command: string;
  every_minutes: number;
  managed_poll_seconds?: number | null;
  timeout_secs: number;
  workspace_id?: string | null;
  workspace_path?: string | null;
  provider: string;
  model: string;
  reasoning_effort?: string | null;
  allowed_workflows: string[];
  max_concurrent_runs: number;
  max_runs_per_window?: number | null;
  lock_provider?: boolean;
  on_start_failure?: FailureHookDef | null;
  window_hours: number;
  enabled: boolean;
}

export interface SkillStepDef {
  kind: 'skill';
  id: string;
  title: string;
  skill?: string | null;
  prompt: string;
  instructions?: string;
  sandbox: SandboxPolicy;
  fresh_context: boolean;
  captures_plan: boolean;
  include_diff: boolean;
  provider?: string | null;
  provider_role?: string | null;
  model?: string | null;
  tier?: 'heavy' | 'medium' | 'light' | null;
  verify?: string | null;
  network: boolean;
  inputs: string[];
  output?: OutputSpec | null;
  required_artifacts: string[];
  timeout_secs: number;
  side_effecting: boolean;
}

export interface GateStepDef {
  kind: 'gate';
  id: string;
  title: string;
  description?: string | null;
  form: GateForm;
  items_from?: string | null;
  choices: string[];
  revise_to?: string | null;
  skip_when?: GateSkipCondition | null;
}

export interface CheckStepDef {
  kind: 'check';
  id: string;
  title: string;
  command: string;
  timeout_secs: number;
  max_auto_fix_attempts: number;
  fix_step: string;
  skipped: boolean;
}

export interface ScriptStepDef {
  kind: 'script';
  id: string;
  title: string;
  command: string;
  timeout_secs: number;
  side_effecting: boolean;
  capture_stdout_as?: string | null;
  output?: OutputSpec | null;
  required_artifacts: string[];
  revise_to?: string | null;
}

export interface CountStepDef {
  kind: 'count';
  id: string;
  title: string;
  source_step: string;
  file: string;
  items_field: string;
  filter?: CountFilter | null;
  max_count: number;
  max_auto_fix_attempts: number;
  fix_step: string;
}

export type WorkflowStepDef =
  | SkillStepDef
  | GateStepDef
  | CheckStepDef
  | ScriptStepDef
  | CountStepDef;

export interface WorkflowDefinition {
  id: string;
  title: string;
  description: string;
  trigger?: TriggerDef | null;
  worktree?: WorktreeSpec | null;
  on_failure?: FailureHookDef | null;
  max_auto_repairs?: number;
  review_fallback?: { provider: string; model?: string; tier?: SkillStepDef['tier'] };
  steps: WorkflowStepDef[];
}

export interface WorkflowValidationIssue {
  step_id?: string | null;
  field?: string | null;
  severity: 'error' | 'warning' | string;
  message: string;
  fix_hint?: string | null;
}

export interface WorkflowDetail {
  id: string;
  scope: 'global' | 'workspace' | string;
  workspace_id?: string | null;
  source: string;
  definition: WorkflowDefinition;
  raw_toml: string;
  issues: WorkflowValidationIssue[];
}

export interface WorkflowValidateResult {
  valid: boolean;
  issues: WorkflowValidationIssue[];
  definition?: WorkflowDefinition | null;
  formatted_toml?: string | null;
}

export interface TriggerPoll {
  reason: string;
  contacted_upstream: boolean;
  next_eligible_at?: string | null;
  schedule_expires_at?: string | null;
  route?: string | null;
}

export interface TriggerSummary {
  poll_v1?: TriggerPoll | null;
  last_upstream_at?: string | null;
  trigger_sha256?: string;
  window_counts?: Record<string, number | null>;
  pending_handbacks?: number | null;
  trigger_id: string;
  title: string;
  workflow_id: string | null;
  allowed_workflows: string[];
  command?: string;
  every_minutes: number;
  managed_poll_seconds?: number | null;
  enabled: boolean;
  max_concurrent_runs: number;
  max_runs_per_window: number | null;
  window_hours: number;
  last_checked_at: string | null;
  last_fired_at: string | null;
  last_error: string | null;
  active_dedupe_keys: string[];
}

export interface TriggerDetail {
  trigger_id: string;
  title: string;
  workflow_id?: string | null;
  source: string;
  is_inline: boolean;
  trigger: TriggerDef;
  raw_toml: string;
}

export interface TriggerTickOutcome {
  poll_v1?: TriggerPoll | null;
  trigger_id: string;
  checked_at: string;
  fired_run_ids: string[];
  skipped_reasons: string[];
  error?: string | null;
}
