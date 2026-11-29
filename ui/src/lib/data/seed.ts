import type {
  ProviderProfile,
  ProviderQuota,
  Session,
  UsageEvent,
  WorkflowSummary,
  Workspace
} from '$lib/types/cockpit';

const nowIso = new Date().toISOString();

export const INITIAL_PROVIDERS: ProviderProfile[] = [
  {
    id: 'gemini',
    name: 'Gemini',
    enabled: false,
    accent: 'gemini',
    transport: 'agy_acp',
    available_transports: [
      { id: 'agy_acp', label: 'agy ACP (stdio)', note: 'On hold' },
      { id: 'agy_cli', label: 'agy CLI (headless)', note: 'On hold' },
      { id: 'gemini_direct', label: 'Direct Gemini API', note: 'Deferred', deferred: true },
      { id: 'openai_compat', label: 'OpenAI-Compatible', note: 'Deferred', deferred: true }
    ],
    binary: 'agy',
    default_effort: 'high',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: true,
      supports_attachments: true,
      supports_tool_disable: true,
      usage_granularity: 'exact_tokens'
    },
    health: {
      reachable: false,
      authenticated: null,
      version: null,
      message: 'On hold until Dec 2',
      checked_at: nowIso
    },
    models: [
      {
        provider_id: 'gemini',
        model_id: 'gemini-4-neon',
        display_name: 'Gemini 4 Neon',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'gemini',
        model_id: 'gemini-4-carbon',
        display_name: 'Gemini 4 Carbon',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high']
      },
      {
        provider_id: 'gemini',
        model_id: 'gemini-4-argon',
        display_name: 'Gemini 4 Argon',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high']
      },
      {
        provider_id: 'gemini',
        model_id: 'gemini-3.8-flash',
        display_name: 'Gemini 3.8 Flash',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high']
      }
    ]
  },
  {
    id: 'codex',
    name: 'Codex',
    enabled: true,
    accent: 'codex',
    transport: 'codex_cli',
    binary: 'codex',
    default_effort: 'high',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: true,
      supports_attachments: true,
      supports_tool_disable: false,
      usage_granularity: 'exact_tokens'
    },
    health: {
      reachable: true,
      authenticated: true,
      version: 'codex-cli 0.163.0',
      message: null,
      checked_at: nowIso
    },
    models: [
      {
        provider_id: 'codex',
        model_id: 'gpt-5.3-codex',
        display_name: 'GPT-5.3 Codex',
        context_window: 400_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'codex',
        model_id: 'gpt-5.3-codex-spark',
        display_name: 'GPT-5.3 Codex Spark',
        context_window: 256_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high']
      },
      {
        provider_id: 'codex',
        model_id: 'gpt-6.1-sol',
        display_name: 'GPT-6.1 Sol',
        context_window: 400_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      }
    ]
  },
  {
    id: 'opencode',
    name: 'opencode Go',
    enabled: true,
    accent: 'opencode',
    transport: 'opencode_cli',
    binary: 'opencode',
    default_effort: 'medium',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: true,
      supports_attachments: true,
      supports_tool_disable: true,
      usage_granularity: 'exact_tokens'
    },
    health: {
      reachable: true,
      authenticated: true,
      version: 'opencode v2.2.6',
      message: null,
      checked_at: nowIso
    },
    models: [
      {
        provider_id: 'opencode',
        model_id: 'fireworks-ai/accounts/fireworks/models/glm-5p3',
        display_name: 'GLM-5.3',
        context_window: 200_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high']
      },
      {
        provider_id: 'opencode',
        model_id: 'fireworks-ai/accounts/fireworks/models/deepseek-v4p1-flash',
        display_name: 'DeepSeek V4.1 Flash',
        context_window: 128_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high']
      },
      {
        provider_id: 'opencode',
        model_id: 'fireworks-ai/accounts/fireworks/models/kimi-k3',
        display_name: 'Kimi K3',
        context_window: 256_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high']
      }
    ]
  },
  {
    id: 'ollama',
    name: 'Ollama',
    enabled: true,
    accent: 'ollama',
    transport: 'openai_compat',
    base_url: 'http://localhost:11434/v1',
    api_key_env: 'OLLAMA_API_KEY',
    capabilities: {
      supports_resume: false,
      supports_streaming: true,
      supports_native_tools: false,
      supports_mcp_injection: false,
      supports_attachments: true,
      supports_tool_disable: true,
      usage_granularity: 'estimated_only'
    },
    health: {
      reachable: false,
      authenticated: null,
      version: null,
      message: null,
      checked_at: nowIso
    },
    models: [
      {
        provider_id: 'ollama',
        model_id: 'ollama-cloud/deepseek-v4-pro',
        display_name: 'DeepSeek V4 Pro',
        context_window: 128_000,
        supports_reasoning: true,
        supports_attachments: false
      },
      {
        provider_id: 'ollama',
        model_id: 'ollama-cloud/gemma4:31b',
        display_name: 'Gemma 4 31B',
        context_window: 128_000,
        supports_reasoning: false,
        supports_attachments: true
      },
      {
        provider_id: 'ollama',
        model_id: 'ollama-cloud/kimi-k2.7-code',
        display_name: 'Kimi K2.7 Code',
        context_window: 128_000,
        supports_reasoning: true,
        supports_attachments: false
      }
    ]
  }
];

export const INITIAL_WORKSPACES: Workspace[] = [
  {
    id: 'ws-cockpit',
    name: 'cockpit',
    root_path: 'C:\\Users\\natha\\Documents\\Codex\\2026-11-25\\i\\cockpit',
    branch: 'main',
    default_provider: 'codex',
    default_model: 'gpt-5.3-codex',
    project_md: '',
    memory_md: '',
    memory_sha256: '00000000',
    git_changes: [],
    sample_files: [
      'README.md',
      'config.example.toml',
      'docs/design/001-architecture.md',
      'crates/cockpit-core/src/backend.rs',
      'crates/cockpit-core/src/quota.rs',
      'src-tauri/src/main.rs',
      'ui/src/routes/+page.svelte'
    ],
    created_at: nowIso,
    last_opened_at: nowIso
  }
];

// No mock chats — start with a single clean, empty chat ready for input.
export const INITIAL_SESSIONS: Session[] = [
  {
    id: 'sess-initial',
    workspace_id: null,
    mode: 'chat',
    approval_policy: 'manual',
    title: 'New chat',
    active_provider: 'codex',
    active_model: 'gpt-5.3-codex',
    reasoning_effort: 'high',
    status: 'idle',
    created_at: nowIso,
    updated_at: nowIso,
    messages: [],
    bindings: []
  }
];

// No mock usage events — ledger fills from real turns.
export const INITIAL_USAGE_EVENTS: UsageEvent[] = [];

export const INITIAL_QUOTAS: ProviderQuota[] = INITIAL_PROVIDERS.map((p) => ({
  provider_id: p.id,
  provider_name: p.name,
  status: 'unavailable',
  source: p.enabled ? p.transport : 'on_hold',
  windows: [
    { kind: 'five_hour', label: '5h', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
    { kind: 'weekly', label: 'Weekly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
    { kind: 'monthly', label: 'Monthly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null }
  ],
  checked_at: nowIso,
  note: p.enabled ? null : 'On hold until Dec 2'
}));

export const INITIAL_WORKFLOWS: WorkflowSummary[] = [
  {
    id: 'feature-delivery',
    title: 'Feature Delivery',
    description:
      'Plan (read-only) → Approve Plan → Implement → Check Tests (≤1 auto-fix) → Fresh-Context Review → Approve Ship → PR Description.',
    source: 'builtin',
    step_count: 7,
    gate_count: 2,
    has_auto_check: true,
    steps: [
      { id: 'plan', title: 'Plan', kind: 'skill' },
      { id: 'approve_plan', title: 'Approve Plan', kind: 'gate' },
      { id: 'implement', title: 'Implement', kind: 'skill' },
      { id: 'test', title: 'Run Verification Check', kind: 'check' },
      { id: 'review', title: 'Independent Review', kind: 'skill' },
      { id: 'approve_ship', title: 'Approve Ship', kind: 'gate' },
      { id: 'pr_description', title: 'PR Description', kind: 'skill' }
    ]
  },
  {
    id: 'quick-change',
    title: 'Quick Change',
    description: 'Plan (read-only) → Approve Plan → Implement & Verify → Approve Result.',
    source: 'builtin',
    step_count: 4,
    gate_count: 2,
    has_auto_check: false,
    steps: [
      { id: 'plan', title: 'Plan', kind: 'skill' },
      { id: 'approve_plan', title: 'Approve Plan', kind: 'gate' },
      { id: 'implement', title: 'Implement & Verify', kind: 'skill' },
      { id: 'approve_result', title: 'Approve Result', kind: 'gate' }
    ]
  }
];
