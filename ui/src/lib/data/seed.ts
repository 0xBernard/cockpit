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
    enabled: true,
    is_builtin: true,
    accent: 'gemini',
    transport: 'agy_acp',
    billing_mode: 'subscription',
    available_transports: [
      { id: 'agy_acp', label: 'agy ACP (stdio)', note: 'Default' },
      { id: 'agy_cli', label: 'agy CLI (headless)', note: 'Fallback' },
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
      supports_readonly_sandbox: true,
      usage_granularity: 'exact_tokens'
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
    is_builtin: true,
    accent: 'codex',
    transport: 'codex_cli',
    billing_mode: 'subscription',
    binary: 'codex',
    default_effort: 'high',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: true,
      supports_attachments: true,
      supports_tool_disable: false,
      supports_readonly_sandbox: true,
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
        model_id: 'gpt-6.3-astra',
        display_name: 'GPT-6.3 Astra',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'codex',
        model_id: 'gpt-6.2-astra',
        display_name: 'GPT-6.2 Astra',
        context_window: 1_000_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'codex',
        model_id: 'gpt-6.2-sol',
        display_name: 'GPT-6.2 Sol',
        context_window: 400_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'codex',
        model_id: 'gpt-6-luna',
        display_name: 'GPT-6 Luna',
        context_window: 256_000,
        supports_reasoning: true,
        supports_attachments: true,
        effort_levels: ['low', 'medium', 'high']
      }
    ]
  },
  {
    id: 'opencode',
    name: 'opencode Go',
    enabled: true,
    is_builtin: true,
    accent: 'opencode',
    transport: 'opencode_cli',
    billing_mode: 'subscription',
    binary: 'opencode',
    default_effort: 'medium',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: true,
      supports_attachments: true,
      supports_tool_disable: true,
      supports_readonly_sandbox: false,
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
    is_builtin: true,
    accent: 'ollama',
    transport: 'openai_compat',
    billing_mode: 'local',
    base_url: 'http://localhost:11434/v1',
    api_key_env: 'OLLAMA_API_KEY',
    capabilities: {
      supports_resume: false,
      supports_streaming: true,
      supports_native_tools: false,
      supports_mcp_injection: false,
      supports_attachments: true,
      supports_tool_disable: true,
      supports_readonly_sandbox: false,
      usage_granularity: 'exact_tokens'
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
  },
  {
    id: 'claude',
    name: 'Claude',
    enabled: false,
    is_builtin: true,
    accent: 'claude',
    transport: 'claude_cli',
    billing_mode: 'subscription',
    binary: 'claude',
    default_effort: 'high',
    capabilities: {
      supports_resume: true,
      supports_streaming: true,
      supports_native_tools: true,
      supports_mcp_injection: false,
      supports_attachments: false,
      supports_tool_disable: true,
      supports_readonly_sandbox: true,
      usage_granularity: 'exact_tokens'
    },
    health: {
      reachable: false,
      authenticated: null,
      version: null,
      message: 'Provider disabled',
      checked_at: nowIso
    },
    models: [
      {
        provider_id: 'claude',
        model_id: 'default',
        display_name: 'Claude Default',
        context_window: 200_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'claude',
        model_id: 'sonnet',
        display_name: 'Claude Sonnet',
        context_window: 200_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'claude',
        model_id: 'opus',
        display_name: 'Claude Opus',
        context_window: 200_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high', 'xhigh']
      },
      {
        provider_id: 'claude',
        model_id: 'haiku',
        display_name: 'Claude Haiku',
        context_window: 200_000,
        supports_reasoning: true,
        supports_attachments: false,
        effort_levels: ['low', 'medium', 'high']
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
    default_model: 'gpt-6.3-astra',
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
    active_model: 'gpt-6.3-astra',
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
  billing_mode: p.billing_mode,
  status: 'unavailable',
  source: p.enabled ? p.transport : 'disabled',
  windows: [
    { kind: 'five_hour', label: '5h', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
    { kind: 'weekly', label: 'Weekly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null },
    { kind: 'monthly', label: 'Monthly', used_percent: null, used_label: null, limit_label: null, resets_at: null, resets_in: null }
  ],
  spend_usd: null,
  credits_remaining_usd: null,
  credits_total_usd: null,
  checked_at: nowIso,
  note: p.enabled ? null : 'Disabled'
}));

export const INITIAL_WORKFLOWS: WorkflowSummary[] = [];
