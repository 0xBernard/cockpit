import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const { render } = await server.ssrLoadModule('svelte/server');
const { exportMilestoneUsageCsv, formatBillingSourceLabel } = await server.ssrLoadModule(
  '/src/lib/utils/format.ts'
);
const { default: ProvidersView } = await server.ssrLoadModule(
  '/src/lib/components/ProvidersView.svelte'
);
const { default: UsageDashboard } = await server.ssrLoadModule(
  '/src/lib/components/UsageDashboard.svelte'
);
const { default: ToolApprovalPanel } = await server.ssrLoadModule(
  '/src/lib/components/ToolApprovalPanel.svelte'
);
const { default: SwarmStatus } = await server.ssrLoadModule(
  '/src/lib/components/SwarmStatus.svelte'
);
const { default: MessageItem } = await server.ssrLoadModule(
  '/src/lib/components/MessageItem.svelte'
);
const { default: SettingsModal } = await server.ssrLoadModule(
  '/src/lib/components/SettingsModal.svelte'
);
const { mapRustSession } = await server.ssrLoadModule(
  '/src/lib/stores/cockpit.svelte.ts'
);
const { ConsultToolLimitError } = await server.ssrLoadModule('/src/lib/transport/client.ts');

test('milestone CSV export and billing source labels distinguish measured, estimated, and missing telemetry', () => {
  const report = {
    milestone: {
      id: 'ms-1',
      workspace_id: 'ws-1',
      root_session_id: 's-1',
      title: 'Wave 3',
      status: 'active',
      created_at: '2026-12-18T00:00:00Z',
      updated_at: '2026-12-18T00:00:00Z'
    },
    totals: {
      calls: 2,
      input_tokens: 1000,
      output_tokens: 500,
      cache_read_tokens: 200,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      total_tokens: 1700,
      measured_cost_usd: 0.12,
      estimated_cost_usd: 0,
      total_cost_usd: 0.12,
      duration_ms: 4200,
      retries: 1,
      missing_usage_calls: 1,
      subscription_calls: 0,
      local_calls: 0,
      completed_calls: 1,
      failed_calls: 0,
      cancelled_calls: 0,
      timed_out_calls: 1
    },
    by_role_model: [],
    by_provider: [],
    by_stage: [],
    by_status: [],
    entries: [
      {
        id: 'e1',
        milestone_id: 'ms-1',
        delegation_id: null,
        parent_delegation_id: null,
        session_id: 's-1',
        message_id: 'm-1',
        provider_id: 'openrouter',
        model_id: 'gpt-5',
        role_name: 'worker',
        stage: 'implementation',
        attempt_status: 'timed_out',
        is_retry: true,
        billing_mode: 'measured_payg',
        usage_available: true,
        input_tokens: 1000,
        output_tokens: 500,
        cache_read_tokens: 200,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        estimated_cost_usd: 0.12,
        duration_ms: 4200,
        created_at: '2026-12-18T00:00:00Z'
      }
    ]
  };

  const csv = exportMilestoneUsageCsv(report);
  assert.ok(csv.includes('milestone_id,milestone_title,created_at,provider_id'));
  assert.ok(csv.includes('"ms-1","Wave 3"'));
  assert.ok(csv.includes('"timed_out","true","measured_payg","true"'));

  assert.deepEqual(formatBillingSourceLabel('measured_payg', true), {
    label: 'MEASURED PAYG',
    isMissing: false,
    isEstimated: false
  });
  assert.deepEqual(formatBillingSourceLabel('subscription', true), {
    label: 'SUBSCRIPTION (EST)',
    isMissing: false,
    isEstimated: true
  });
  assert.deepEqual(formatBillingSourceLabel('unavailable', false), {
    label: 'MISSING TELEMETRY',
    isMissing: true,
    isEstimated: false
  });
});

test('milestone export URL encodes filters and format cleanly', () => {
  const url = transport.exportMilestoneUsageUrl('http://127.0.0.1:7420/', 'ms-1', 'csv', {
    provider_id: 'codex',
    stage: 'review',
    attempt_status: 'failed',
    include_retries: false
  });
  assert.equal(
    url,
    'http://127.0.0.1:7420/api/milestones/ms-1/usage/export?provider_id=codex&stage=review&attempt_status=failed&include_retries=false&format=csv'
  );
});

test('ProvidersView renders sandbox capability pills and limitations callout', () => {
  cockpit.providers = [
    {
      id: 'codex',
      name: 'Codex CLI',
      enabled: true,
      accent: 'codex',
      transport: 'codex_cli',
      billing_mode: 'subscription',
      timeouts: { inactivity_secs: 120, total_secs: 600 },
      capabilities: {
        supports_resume: true,
        supports_streaming: true,
        supports_native_tools: true,
        supports_mcp_injection: true,
        supports_attachments: true,
        supports_tool_disable: true,
        supports_readonly_sandbox: true,
        usage_granularity: 'exact_tokens',
        sandbox: {
          enforces_filesystem_boundary: true,
          enforces_network_isolation: true,
          enforces_git_restrictions: false,
          enforces_shell_allowlist: true,
          enforces_protected_paths: true,
          limitations: ['Git subcommand inspection depends on CLI wrapper']
        }
      },
      health: { reachable: true, authenticated: true, version: '1.0', message: null, checked_at: '' },
      models: []
    }
  ];

  const html = render(ProvidersView).body;
  for (const needle of [
    'RO-SANDBOX',
    'FS-BOUND',
    'NET-ISO',
    'GIT-LOCK',
    'SHELL-ALLOW',
    'PATH-GUARD',
    'SANDBOX LIMITATIONS',
    'Git subcommand inspection depends on CLI wrapper'
  ]) {
    assert.ok(html.includes(needle), `expected ProvidersView to contain ${needle}`);
  }
});

test('UsageDashboard renders milestone breakdown table, total row, and inline extension approval card', () => {
  cockpit.milestones = [
    {
      id: 'ms-42',
      workspace_id: 'ws-1',
      root_session_id: 's-1',
      title: 'Milestone Alpha',
      status: 'active',
      created_at: '2026-12-18T00:00:00Z',
      updated_at: '2026-12-18T00:00:00Z'
    }
  ];
  cockpit.selectedMilestoneId = 'ms-42';
  cockpit.milestoneBudget = {
    milestone_id: 'ms-42',
    inherited_from_milestone_id: null,
    max_tokens: 10000,
    max_cost_usd: 5.0,
    max_elapsed_secs: 600,
    warning_threshold_pct: 80,
    stop_threshold_pct: 100,
    unavailable_telemetry_policy: 'allow_with_warning',
    spent_tokens: 9500,
    spent_cost_usd: 4.9,
    elapsed_secs: 300,
    active_reserved_tokens: 500,
    active_reserved_cost_usd: 0.1,
    pending_extensions: [
      {
        id: 'ext-1',
        milestone_id: 'ms-42',
        requested_add_tokens: 5000,
        requested_add_cost_usd: 2.5,
        requested_add_elapsed_secs: 300,
        status: 'pending',
        reason: 'Finish final verifier pass',
        decided_at: null,
        created_at: '2026-12-18T00:00:00Z'
      }
    ],
    exhausted: true,
    warning_emitted: true,
    missing_telemetry_count: 1,
    started_at: '2026-12-18T00:00:00Z',
    updated_at: '2026-12-18T00:00:00Z'
  };
  cockpit.milestoneUsageReport = {
    milestone: cockpit.milestones[0],
    totals: {
      calls: 3,
      input_tokens: 6000,
      output_tokens: 3500,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      total_tokens: 9500,
      measured_cost_usd: 4.9,
      estimated_cost_usd: 0,
      total_cost_usd: 4.9,
      duration_ms: 15000,
      retries: 1,
      missing_usage_calls: 1,
      subscription_calls: 0,
      local_calls: 0,
      completed_calls: 2,
      failed_calls: 0,
      cancelled_calls: 0,
      timed_out_calls: 1
    },
    by_role_model: [
      {
        role_name: 'Implementer',
        model_id: 'gpt-5',
        provider_id: 'openrouter',
        calls: 3,
        input_tokens: 6000,
        output_tokens: 3500,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        measured_cost_usd: 4.9,
        estimated_cost_usd: 0,
        total_cost_usd: 4.9,
        duration_ms: 15000,
        retries: 1,
        missing_usage_calls: 1,
        subscription_calls: 0,
        local_calls: 0
      }
    ],
    by_provider: [],
    by_stage: [],
    by_status: [],
    entries: []
  };

  const html = render(UsageDashboard).body;
  for (const needle of [
    'EXHAUSTED',
    'Approve extension',
    'Finish final verifier pass',
    'Implementer',
    'Milestone Total',
    'MISSING TELEMETRY: 1 CALL(S)'
  ]) {
    assert.ok(html.includes(needle), `expected UsageDashboard to contain ${needle}`);
  }
});

test('ToolApprovalPanel renders policy rule, reason, profile, and session override button', () => {
  cockpit.sessions = [
    {
      id: 'sess-1',
      workspace_id: 'ws-1',
      mode: 'work',
      approval_policy: 'manual',
      permission_profile: 'workspace_edit_supervised',
      permission_overrides: null,
      title: 'Test',
      active_provider: 'codex',
      active_model: 'gpt-5',
      reasoning_effort: 'high',
      status: 'streaming',
      created_at: '',
      updated_at: '',
      messages: [],
      bindings: []
    }
  ];
  cockpit.activeSessionId = 'sess-1';
  cockpit.toolApprovals = [
    {
      id: 'app-1',
      session_id: 'sess-1',
      can_remember: true,
      action: {
        title: 'Run npm test',
        kind: 'execute',
        rule: 'shell_policy',
        reason: 'Shell execution requires approval in workspace_edit_supervised',
        profile: 'workspace_edit_supervised'
      }
    }
  ];

  const prevDesktop = cockpit.isDesktop;
  cockpit.isDesktop = true;
  try {
    const html = render(ToolApprovalPanel).body;
    for (const needle of [
      'workspace_edit_supervised',
      'rule: shell_policy',
      'Shell execution requires approval in workspace_edit_supervised',
      'Allow shell in session'
    ]) {
      assert.ok(html.includes(needle), `expected ToolApprovalPanel to contain ${needle}`);
    }
  } finally {
    cockpit.isDesktop = prevDesktop;
  }
});

test('SwarmStatus renders coordinator badge, verifier coverage warning, and delegation tree', () => {
  cockpit.sessions = [
    {
      id: 'sess-swarm',
      workspace_id: 'ws-1',
      mode: 'work',
      approval_policy: 'manual',
      title: 'Swarm session',
      active_provider: 'codex',
      active_model: 'gpt-5',
      reasoning_effort: 'high',
      status: 'streaming',
      created_at: '',
      updated_at: '',
      messages: [
        {
          id: 'm-1',
          session_id: 'sess-swarm',
          seq: 1,
          role: 'assistant',
          provider_id: 'codex',
          model_id: 'gpt-5',
          content_md: '',
          reasoning_md: null,
          attachments: [],
          tool_invocations: [
            {
              id: 'inv-plan',
              call_id: 'c1',
              tool_name: 'swarm_plan',
              is_subagent: false,
              status: 'ok',
              args_json: {},
              result_text: '[]',
              is_error: false,
              started_at: '',
              ended_at: '',
              duration_ms: 100
            }
          ],
          warnings: [],
          usage: null,
          stop_reason: null,
          created_at: ''
        }
      ],
      bindings: []
    }
  ];
  cockpit.activeSessionId = 'sess-swarm';

  const board = {
    roles: [],
    cards: [],
    status: 'streaming',
    coordinator: 'Quartermaster',
    continuation: {
      session_id: 'sess-swarm',
      enabled: true,
      max_iterations: 5,
      max_duration_secs: 3600,
      max_tokens: null,
      max_cost_usd: null,
      max_consecutive_failures: 2,
      pause_on_human_decision: true,
      iterations_used: 2,
      consecutive_failures: 0,
      started_at: null,
      updated_at: ''
    },
    verifier_coverage: {
      complete: false,
      inspected_files: ['src/main.rs'],
      omitted_files: ['src/big.rs'],
      reason: 'Diff truncated at 512KiB'
    },
    delegations: [
      {
        id: 'del-root',
        milestone_id: 'ms-1',
        parent_session_id: 'sess-swarm',
        parent_delegation_id: null,
        child_session_id: null,
        kind: 'swarm',
        role_name: 'Quartermaster',
        stage: 'coordinator',
        depth: 0,
        status: 'running',
        timeout_kind: null,
        timeout_source: null,
        partial_output: null,
        result_summary: null,
        error_message: null,
        continuation_claimed: false,
        created_at: '2026-12-18T00:00:00Z',
        updated_at: '2026-12-18T00:00:00Z',
        completed_at: null
      },
      {
        id: 'del-child',
        milestone_id: 'ms-1',
        parent_session_id: 'sess-swarm',
        parent_delegation_id: 'del-root',
        child_session_id: null,
        kind: 'swarm_worker',
        role_name: 'Implementer',
        stage: 'worker',
        depth: 1,
        status: 'timed_out',
        timeout_kind: 'inactivity',
        timeout_source: 'swarm_worker',
        partial_output: 'Wrote half the file',
        result_summary: null,
        error_message: null,
        continuation_claimed: false,
        created_at: '2026-12-18T00:00:01Z',
        updated_at: '2026-12-18T00:00:02Z',
        completed_at: '2026-12-18T00:00:02Z'
      }
    ]
  };

  const html = render(SwarmStatus, { props: { expanded: true, board } }).body;
  for (const needle of [
    'Coordinator: @Quartermaster',
    'Auto-continue 2/5',
    'Verifier coverage: Incomplete',
    'src/big.rs',
    'DELEGATION TREE (2)',
    'Implementer',
    'Wrote half the file',
    'Cancel'
  ]) {
    assert.ok(html.includes(needle), `expected SwarmStatus to contain ${needle}`);
  }
});

test('MessageItem renders timeout badge and partial output preservation indicator', () => {
  const html = render(MessageItem, {
    props: {
      message: {
        id: 'm-to',
        session_id: 'sess-1',
        seq: 2,
        role: 'assistant',
        provider_id: 'codex',
        model_id: 'gpt-5',
        content_md: 'Partial progress here',
        reasoning_md: null,
        attachments: [],
        tool_invocations: [],
        warnings: [{ code: 'provider_inactivity_timeout', message: 'Timed out after 120s' }],
        usage: {
          input_tokens: 100,
          output_tokens: 50,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
          reasoning_tokens: 0,
          latency_ms: 120000,
          usage_source: 'exact'
        },
        stop_reason: 'timeout',
        timeout_kind: 'inactivity',
        timeout_source: 'provider:codex',
        created_at: '2026-12-18T00:00:00Z'
      }
    }
  }).body;

  for (const needle of [
    'inactivity timeout',
    'provider:codex',
    'Partial output &amp; usage preserved',
    'Partial progress here'
  ]) {
    assert.ok(html.includes(needle), `expected MessageItem to contain ${needle}`);
  }
});

test('resyncFromDaemon maps server approval_policy, permission_profile, timeouts, and profiles', async () => {
  const origGetConn = transport.getConnection;
  const origBootstrap = transport.bootstrap;
  const origListMs = transport.listMilestones;
  const origListDel = transport.listDelegations;
  const origApprovals = transport.pendingApprovals;

  transport.getConnection = async () => ({ base_url: 'http://127.0.0.1:7420', token: 'tok', mode: 'local_spawned' });
  transport.listMilestones = async () => [];
  transport.listDelegations = async () => [];
  transport.pendingApprovals = async () => [];
  transport.bootstrap = async () => ({
    workspaces: [],
    sessions: [
      {
        id: 's-srv',
        workspace_id: null,
        mode: 'work',
        approval_policy: 'yolo',
        permission_profile: 'workspace_full',
        permission_overrides: {
          session_id: 's-srv',
          profile_name: 'workspace_full',
          overrides: { network: 'deny' },
          updated_at: '2026-12-18T00:00:00Z'
        },
        title: 'Server Session',
        active_provider: 'codex',
        active_model: 'gpt-5',
        status: 'idle',
        created_at: '2026-12-18T00:00:00Z',
        updated_at: '2026-12-18T00:00:00Z',
        messages: [],
        bindings: []
      }
    ],
    usage_events: [],
    providers: [],
    quotas: [],
    workflows: [],
    workflow_runs: [],
    skill_dirs: [],
    skills: [],
    timeouts: {
      acp_prompt: { inactivity_secs: 200, total_secs: 700 },
      board_consultation: { inactivity_secs: 90, total_secs: 180 },
      swarm_planning: { inactivity_secs: 60, total_secs: 90 },
      swarm_worker: { inactivity_secs: 300, total_secs: 900 },
      swarm_verifier: { inactivity_secs: 300, total_secs: 900 },
      provider_default: { inactivity_secs: 300, total_secs: 900 },
      providers: {}
    },
    permission_profiles: {
      read_only: {
        name: 'read_only',
        description: 'RO',
        workspace_read: 'allow',
        workspace_write: 'deny',
        workspace_delete_move: 'deny',
        out_of_workspace: 'deny',
        shell: 'deny',
        network: 'deny',
        external_mcp: 'deny',
        git_read: 'allow',
        git_write: 'deny',
        allowed_commands: [],
        protected_paths: [],
        strict_enforcement: true
      }
    },
    default_permission_profile: 'read_only'
  });

  const prevDesktop = cockpit.isDesktop;
  cockpit.isDesktop = true;
  try {
    await cockpit.resyncFromDaemon();
    const s = cockpit.sessions.find((x) => x.id === 's-srv');
    assert.ok(s);
    assert.equal(s.approval_policy, 'yolo');
    assert.equal(s.permission_profile, 'workspace_full');
    assert.equal(s.permission_overrides?.overrides?.network, 'deny');
    assert.equal(cockpit.timeouts.acp_prompt.inactivity_secs, 200);
    assert.equal(cockpit.defaultPermissionProfile, 'read_only');
    assert.ok(cockpit.permissionProfiles.read_only);
  } finally {
    cockpit.isDesktop = prevDesktop;
    transport.getConnection = origGetConn;
    transport.bootstrap = origBootstrap;
    transport.listMilestones = origListMs;
    transport.listDelegations = origListDel;
    transport.pendingApprovals = origApprovals;
  }
});

test('consult preserves 504 timeout_kind, timeout_source, partial_output, actual, decision, and session', async t => {
  t.mock.method(transport, 'getCapabilities', async () => ({ capabilities: { model_policy_v1: true } }));
  const { ConsultTimeoutError } = await server.ssrLoadModule('/src/lib/transport/client.ts');
  const origFetch = globalThis.fetch;
  const origGetConn = transport.getConnection;
  const prevDesktop = cockpit.isDesktop;

  transport.getConnection = async () => ({
    base_url: 'http://127.0.0.1:7420',
    token: 'tok',
    mode: 'local_spawned'
  });
  cockpit.isDesktop = true;

  globalThis.fetch = async () =>
    new Response(
      JSON.stringify({
        error: { code: 'consult_timeout', message: 'Board consultation timed out' },
        timeout_kind: 'inactivity',
        timeout_source: 'board_consultation',
        partial_output: 'Partial consult answer',
        answer: 'Partial consult answer',
        decision: {
          action: 'fresh',
          reason: 'timeout',
          idle_secs: null,
          context_tokens: 0,
          forecast: { samples: 0, hit_percent: null, expected_cached_tokens: null },
          resume_equivalent_tokens: null,
          compact_tokens: null
        },
        actual: {
          resumed: false,
          cache_read_tokens: null,
          input_tokens: 42,
          first_text_ms: 120,
          latency_ms: 90000
        },
        session: {
          id: 'sess-timeout-consult',
          workspace_id: null,
          mode: 'chat',
          approval_policy: 'manual',
          title: 'Consult Timeout',
          active_provider: 'codex',
          active_model: 'gpt-5',
          status: 'error',
          created_at: '2026-12-18T00:00:00Z',
          updated_at: '2026-12-18T00:00:00Z',
          messages: [],
          bindings: []
        }
      }),
      { status: 504, headers: { 'Content-Type': 'application/json' } }
    );

  try {
    await assert.rejects(
      () =>
        cockpit.consult(
          {
            driver_id: 'd1',
            provider_id: 'codex',
            model_id: 'gpt-5',
            agent: 'QA',
            session_policy: 'fresh',
            user_text: 'Check'
          },
          new AbortController().signal
        ),
      (err) => {
        assert.ok(err instanceof ConsultTimeoutError);
        assert.equal(err.payload.timeout_kind, 'inactivity');
        assert.equal(err.payload.timeout_source, 'board_consultation');
        assert.equal(err.payload.partial_output, 'Partial consult answer');
        assert.equal(err.payload.actual?.input_tokens, 42);
        assert.equal(err.payload.decision?.action, 'fresh');
        assert.equal(err.payload.session?.id, 'sess-timeout-consult');
        return true;
      }
    );
    assert.ok(cockpit.sessions.some((s) => s.id === 'sess-timeout-consult'));
  } finally {
    globalThis.fetch = origFetch;
    transport.getConnection = origGetConn;
    cockpit.isDesktop = prevDesktop;
  }
});

function withMockStorage(fn) {
  const store = new Map();
  const prevWindow = globalThis.window;
  globalThis.window = {
    localStorage: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => {
        store.set(k, String(v));
      },
      removeItem: (k) => {
        store.delete(k);
      }
    }
  };
  return Promise.resolve()
    .then(() => fn(store))
    .finally(() => {
      if (prevWindow === undefined) delete globalThis.window;
      else globalThis.window = prevWindow;
    });
}

test('mapRustSession resolves reasoning_effort without defaulting blindly to high', async () => {
  await withMockStorage((store) => {
    const providers = [{ id: 'codex', default_effort: 'low', models: [] }];
    const base = {
      id: 's1',
      workspace_id: null,
      mode: 'chat',
      title: 'Test',
      active_provider: 'codex',
      active_model: 'gpt-5',
      status: 'idle',
      created_at: '',
      updated_at: '',
      messages: [],
      bindings: []
    };

    // 1. No server effort, no existing, no storage, no provider -> 'medium' (never 'high')
    assert.equal(mapRustSession(base).reasoning_effort, 'medium');

    // 2. Provider default_effort used if no server/existing/storage
    assert.equal(mapRustSession(base, undefined, providers).reasoning_effort, 'low');

    // 3. Storage preferredEffort takes precedence over provider default
    store.set('cockpit.preferredEffort', 'xhigh');
    assert.equal(mapRustSession(base, undefined, providers).reasoning_effort, 'xhigh');

    // 4. Existing in-memory session effort takes precedence over storage and provider default
    assert.equal(
      mapRustSession(base, { reasoning_effort: 'medium' }, providers).reasoning_effort,
      'medium'
    );

    // 5. Explicit server reasoning_effort takes top precedence
    assert.equal(
      mapRustSession({ ...base, reasoning_effort: 'low' }, { reasoning_effort: 'medium' }, providers)
        .reasoning_effort,
      'low'
    );
  });
});

test('setReasoningEffort persists to localStorage and PATCH /api/sessions/{id}, and hydrateFromBootstrap preserves it', async () => {
  await withMockStorage(async (store) => {
    const origUpdateEffort = transport.updateSessionEffort;
    const origCreateSession = transport.createSession;
    const prevDesktop = cockpit.isDesktop;
    const prevSessions = cockpit.sessions;
    const prevActive = cockpit.activeSessionId;
    const prevProviders = cockpit.providers;

    const patchCalls = [];
    const createCalls = [];
    transport.updateSessionEffort = async (id, effort) => {
      patchCalls.push([id, effort]);
    };
    transport.createSession = async (args) => {
      createCalls.push(args);
      return {
        ...args,
        id: 'sess-created',
        status: 'idle',
        created_at: '',
        updated_at: '',
        messages: [],
        bindings: []
      };
    };
    cockpit.isDesktop = true;

    try {
      await cockpit.hydrateFromBootstrap(
        {
          workspaces: [],
          sessions: [
            {
              id: 's-keep',
              workspace_id: null,
              mode: 'chat',
              title: 'Keep Effort',
              active_provider: 'codex',
              active_model: 'gpt-5',
              status: 'idle',
              created_at: '',
              updated_at: '',
              messages: [],
              bindings: []
            }
          ],
          usage_events: [],
          providers: [
            {
              id: 'codex',
              display_name: 'Codex',
              enabled: true,
              is_builtin: true,
              transport: 'codex_cli',
              billing_mode: 'subscription',
              binary: null,
              base_url: null,
              api_key_env: null,
              api_key_file: null,
              default_effort: 'high',
              tool_limits: { max_rounds: 16, on_limit: 'warn_only' },
              capabilities: null,
              model_catalog: [],
              credits_balance_usd: null,
              input_price_per_mtok: null,
              output_price_per_mtok: null,
              health: { reachable: true, authenticated: true, version: '1.0', message: null },
              models: [
                {
                  provider_id: 'codex',
                  model_id: 'gpt-5',
                  display_name: 'GPT-5',
                  context_window: 128000,
                  supports_reasoning: true
                }
              ]
            }
          ],
          quotas: [],
          workflows: [],
          workflow_runs: [],
          skill_dirs: [],
          skills: [],
          tool_limits: {
            default_max_rounds: 30,
            board_consultation_max_rounds: 20,
            swarm_worker_max_rounds: 35,
            swarm_verifier_max_rounds: 25,
            on_limit: 'fail',
            require_explicit_worker_status: false,
            providers: {}
          }
        },
        false
      );

      assert.equal(cockpit.toolLimits.default_max_rounds, 30);
      assert.equal(cockpit.toolLimits.on_limit, 'fail');
      assert.equal(cockpit.toolLimits.require_explicit_worker_status, false);
      assert.deepEqual(cockpit.providers[0].tool_limits, { max_rounds: 16, on_limit: 'warn_only' });

      cockpit.setReasoningEffort('low');
      assert.equal(cockpit.activeSession.reasoning_effort, 'low');
      assert.equal(store.get('cockpit.preferredEffort'), 'low');
      assert.deepEqual(patchCalls, [['s-keep', 'low']]);

      // Resync without reasoning_effort on server record preserves in-memory 'low' (never resets to 'high')
      await cockpit.hydrateFromBootstrap(
        {
          workspaces: [],
          sessions: [
            {
              id: 's-keep',
              workspace_id: null,
              mode: 'chat',
              title: 'Keep Effort',
              active_provider: 'codex',
              active_model: 'gpt-5',
              status: 'idle',
              created_at: '',
              updated_at: '',
              messages: [],
              bindings: []
            }
          ],
          usage_events: [],
          providers: [],
          quotas: [],
          workflows: [],
          workflow_runs: [],
          skill_dirs: [],
          skills: []
        },
        true
      );
      assert.equal(cockpit.activeSession.reasoning_effort, 'low');

      // New session initializes reasoning_effort from preferredEffort and sends it to createSession
      await cockpit.createSession('chat');
      assert.equal(createCalls[0].reasoning_effort, 'low');
      assert.equal(cockpit.activeSession.reasoning_effort, 'low');
    } finally {
      transport.updateSessionEffort = origUpdateEffort;
      transport.createSession = origCreateSession;
      cockpit.isDesktop = prevDesktop;
      cockpit.sessions = prevSessions;
      cockpit.activeSessionId = prevActive;
      cockpit.providers = prevProviders;
    }
  });
});

test('reflectModel preserves session reasoning_effort and never silently resets to high', () => {
  const prevSessions = cockpit.sessions;
  const prevProviders = cockpit.providers;
  const prevDesktop = cockpit.isDesktop;
  cockpit.isDesktop = false;

  try {
    cockpit.providers = [
      {
        id: 'prov-a',
        name: 'Provider A',
        enabled: true,
        accent: 'codex',
        transport: 'codex_cli',
        billing_mode: 'subscription',
        default_effort: 'high',
        health: { reachable: true, authenticated: true, version: null, message: null, checked_at: '' },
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
        models: [
          {
            provider_id: 'prov-a',
            model_id: 'm-any',
            display_name: 'Any',
            context_window: null,
            supports_reasoning: true
          },
          {
            provider_id: 'prov-a',
            model_id: 'm-restricted',
            display_name: 'Restricted',
            context_window: null,
            supports_reasoning: true,
            effort_levels: ['low', 'medium']
          }
        ]
      }
    ];
    cockpit.sessions = [
      {
        id: 's-reflect',
        workspace_id: null,
        mode: 'chat',
        approval_policy: 'manual',
        title: 'Reflect',
        active_provider: 'other',
        active_model: 'old',
        reasoning_effort: 'low',
        status: 'idle',
        created_at: '',
        updated_at: '',
        messages: [],
        bindings: []
      }
    ];

    // Switching to provider with default_effort='high' and no effort_levels preserves 'low'
    assert.equal(cockpit.reflectModel('s-reflect', 'prov-a', 'm-any'), true);
    assert.equal(cockpit.sessions[0].reasoning_effort, 'low');

    // Switching from 'xhigh' to model supporting ['low', 'medium'] clamps to closest ('medium'), not 'high'
    cockpit.sessions[0].reasoning_effort = 'xhigh';
    assert.equal(cockpit.reflectModel('s-reflect', 'prov-a', 'm-restricted'), true);
    assert.equal(cockpit.sessions[0].reasoning_effort, 'medium');

    // Explicit effort overrides
    assert.equal(cockpit.reflectModel('s-reflect', 'prov-a', 'm-any', 'xhigh'), true);
    assert.equal(cockpit.sessions[0].reasoning_effort, 'xhigh');
  } finally {
    cockpit.sessions = prevSessions;
    cockpit.providers = prevProviders;
    cockpit.isDesktop = prevDesktop;
  }
});

test('saveToolLimits sends PUT /api/config/tool-limits and SettingsModal/ProvidersView render controls', async () => {
  const origRequestJson = transport.requestJson;
  const prevDesktop = cockpit.isDesktop;
  const prevLimits = cockpit.toolLimits;
  const prevProviders = cockpit.providers;
  const requests = [];
  transport.requestJson = async (method, path, body) => {
    requests.push({ method, path, body });
    return body;
  };
  cockpit.isDesktop = true;

  try {
    const nextLimits = {
      default_max_rounds: 28,
      board_consultation_max_rounds: 18,
      swarm_worker_max_rounds: 44,
      swarm_verifier_max_rounds: 30,
      on_limit: 'final_synthesis',
      require_explicit_worker_status: true,
      providers: {}
    };
    await cockpit.saveToolLimits(nextLimits);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, 'PUT');
    assert.equal(requests[0].path, '/api/config/tool-limits');
    assert.deepEqual(requests[0].body, nextLimits);

    cockpit.providers = [
      {
        id: 'codex',
        name: 'Codex CLI',
        enabled: true,
        accent: 'codex',
        transport: 'codex_cli',
        billing_mode: 'subscription',
        default_effort: 'medium',
        tool_limits: { max_rounds: 22, on_limit: 'warn_only' },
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
        health: { reachable: true, authenticated: true, version: '1.0', message: null, checked_at: '' },
        models: []
      }
    ];

    const settingsHtml = render(SettingsModal, { props: { hasDraft: false } }).body;
    for (const needle of [
      'Tool Call Limits &amp; Swarm Failure Modes',
      'Default max rounds',
      'Board consultation max rounds',
      'Swarm worker max rounds',
      'Swarm verifier max rounds',
      'Synthesize partial findings (no tools)',
      'Require explicit worker completion status',
      '[tool_limits]',
      'default_max_rounds = 28',
      'tool_limits = { max_rounds = 22, on_limit = "warn_only" }'
    ]) {
      assert.ok(settingsHtml.includes(needle), `expected SettingsModal to contain ${needle}`);
    }

    const providersHtml = render(ProvidersView).body;
    for (const needle of ['Default effort', 'Max rounds', 'On limit', 'unset', 'xhigh']) {
      assert.ok(providersHtml.includes(needle), `expected ProvidersView to contain ${needle}`);
    }
  } finally {
    transport.requestJson = origRequestJson;
    cockpit.isDesktop = prevDesktop;
    cockpit.toolLimits = prevLimits;
    cockpit.providers = prevProviders;
  }
});

test('consult surfaces tool_limit_reached alongside preserved synthesis and MessageItem renders warning banner', async () => {
  const origConsult = transport.consult;
  const prevProviders = cockpit.providers;
  const prevSessions = cockpit.sessions;

  cockpit.providers = [{ id: 'codex', default_effort: 'low', models: [] }];
  cockpit.sessions = [
    {
      id: 'sess-limit',
      workspace_id: null,
      mode: 'chat',
      approval_policy: 'manual',
      title: 'Existing',
      active_provider: 'codex',
      active_model: 'gpt-5',
      reasoning_effort: 'low',
      status: 'idle',
      created_at: '',
      updated_at: '',
      messages: [],
      bindings: []
    }
  ];

  transport.consult = async () => ({
    failure: 'Tool call round limit (24) reached; synthesized partial findings without tools.',
    tool_limit_reached: true,
    stop_reason: 'tool_round_limit_synthesized',
    answer: 'Synthesized findings from partial reads',
    partial_output: 'Synthesized findings from partial reads',
    message_id: 'm-lim',
    decision: {
      action: 'fresh',
      reason: 'new',
      idle_secs: null,
      context_tokens: 0,
      forecast: { samples: 0, hit_percent: null, expected_cached_tokens: null },
      resume_equivalent_tokens: null,
      compact_tokens: null
    },
    actual: {
      resumed: false,
      cache_read_tokens: null,
      input_tokens: 100,
      first_text_ms: 50,
      latency_ms: 1200
    },
    session: {
      id: 'sess-limit',
      workspace_id: null,
      mode: 'chat',
      approval_policy: 'manual',
      title: 'Existing',
      active_provider: 'codex',
      active_model: 'gpt-5',
      status: 'idle',
      created_at: '',
      updated_at: '',
      messages: [
        {
          id: 'm-lim',
          session_id: 'sess-limit',
          seq: 1,
          role: 'assistant',
          provider_id: 'codex',
          model_id: 'gpt-5',
          content_md: 'Synthesized findings from partial reads',
          reasoning_md: null,
          attachments_json: '[]',
          stop_reason: 'tool_round_limit_synthesized',
          tool_limit_reached: true,
          created_at: '',
          tool_invocations: [],
          usage: null
        }
      ],
      bindings: []
    }
  });

  try {
    await assert.rejects(
      () =>
        cockpit.consult(
          {
            driver_id: 'd1',
            provider_id: 'codex',
            model_id: 'gpt-5',
            agent: 'QA',
            session_policy: 'fresh',
            user_text: 'Inspect'
          },
          new AbortController().signal
        ),
      (err) => {
        assert.ok(err instanceof ConsultToolLimitError);
        assert.equal(err.payload.tool_limit_reached, true);
        assert.equal(err.payload.stop_reason, 'tool_round_limit_synthesized');
        assert.equal(err.payload.answer, 'Synthesized findings from partial reads');
        return true;
      }
    );
    // Preserves existing session's 'low' effort when Rust omits reasoning_effort
    assert.equal(cockpit.sessions.find((s) => s.id === 'sess-limit')?.reasoning_effort, 'low');

    const msgHtml = render(MessageItem, {
      props: {
        message: cockpit.sessions.find((s) => s.id === 'sess-limit').messages[0]
      }
    }).body;
    for (const needle of [
      'TOOL LIMIT',
      'tool_limit_reached',
      'tool_round_limit_synthesized',
      'Synthesized partial findings preserved',
      'Synthesized findings from partial reads'
    ]) {
      assert.ok(msgHtml.includes(needle), `expected MessageItem to contain ${needle}`);
    }
  } finally {
    transport.consult = origConsult;
    cockpit.providers = prevProviders;
    cockpit.sessions = prevSessions;
  }
});

test('SwarmStatus renders explicit worker terminal status badges and missing_prerequisites details', () => {
  const prevSessions = cockpit.sessions;
  const prevActive = cockpit.activeSessionId;

  const jobs = [
    { name: 'w-ok', role: 'Dev', task: 'Done task', checks: [] },
    { name: 'w-inc', role: 'Dev', task: 'Incomplete task', checks: [] },
    { name: 'w-blk', role: 'Dev', task: 'Blocked task', checks: [] },
    { name: 'w-lim', role: 'Dev', task: 'Tool-limited task', checks: [] },
    { name: 'w-unr', role: 'Dev', task: 'Unreported task', checks: [] },
    { name: 'w-fail', role: 'Dev', task: 'Failed task', checks: [] },
    { name: 'v-skip', role: 'QA', task: 'Verify workers', checks: ['w-blk'], depends_on: ['w-blk'] }
  ];

  cockpit.sessions = [
    {
      id: 'sess-worker-statuses',
      workspace_id: 'ws-1',
      mode: 'work',
      approval_policy: 'manual',
      title: 'Swarm statuses',
      active_provider: 'codex',
      active_model: 'gpt-5',
      reasoning_effort: 'medium',
      status: 'idle',
      created_at: '',
      updated_at: '',
      messages: [
        {
          id: 'm-sw',
          session_id: 'sess-worker-statuses',
          seq: 1,
          role: 'assistant',
          provider_id: 'codex',
          model_id: 'gpt-5',
          content_md: 'Done',
          reasoning_md: null,
          attachments: [],
          tool_invocations: [
            {
              id: 'inv-plan',
              call_id: 'c0',
              tool_name: 'swarm_plan',
              is_subagent: false,
              status: 'ok',
              args_json: {},
              result_text: JSON.stringify(jobs),
              is_error: false,
              started_at: '',
              ended_at: '',
              duration_ms: 50
            },
            ...[
              ['w-ok', 'completed', false, undefined],
              ['w-inc', 'incomplete', true, undefined],
              ['w-blk', 'blocked', true, undefined],
              ['w-lim', 'tool_limit_reached', true, undefined],
              ['w-unr', 'unreported', true, undefined],
              ['w-fail', 'failed', true, undefined],
              ['v-skip', 'skipped_missing_prereqs', true, ['w-blk']]
            ].map(([name, wStatus, isErr, missing], idx) => ({
              id: `inv-${idx}`,
              call_id: `c-${idx}`,
              tool_name: `swarm/@${name}`,
              is_subagent: true,
              status: isErr ? 'error' : 'ok',
              args_json: {
                status: wStatus,
                ...(missing ? { missing_prerequisites: missing } : {})
              },
              result_text: `${name} output`,
              is_error: isErr,
              started_at: '',
              ended_at: '',
              duration_ms: 100
            }))
          ],
          warnings: [],
          usage: null,
          stop_reason: null,
          created_at: ''
        }
      ],
      bindings: []
    }
  ];
  cockpit.activeSessionId = 'sess-worker-statuses';

  try {
    const html = render(SwarmStatus, { props: { expanded: true } }).body;
    for (const needle of [
      'completed',
      'incomplete',
      'blocked',
      'tool_limit_reached',
      'unreported',
      'failed',
      'skipped_missing_prereqs',
      'Missing prerequisites:',
      'w-blk'
    ]) {
      assert.ok(html.includes(needle), `expected SwarmStatus to contain ${needle}`);
    }
  } finally {
    cockpit.sessions = prevSessions;
    cockpit.activeSessionId = prevActive;
  }
});

test('Guarded Codex stays config-only and never replaces or enters the transport selector', () => {
  const provider = {
    id: 'codex', name: 'Codex', accent: 'codex', enabled: true, billing_mode: 'subscription',
    capabilities: {}, models: [], health: { reachable: true, authenticated: false },
    available_transports: [
      { id: 'codex_cli', label: 'Codex CLI' }, { id: 'codex_guarded', label: 'Guarded Codex' }
    ]
  };
  cockpit.providers = [{ ...provider, transport: 'codex_guarded' }];
  const guarded = render(ProvidersView).body;
  assert.match(guarded, /Guarded Codex/);
  assert.match(guarded, /codex login/);
  assert.match(guarded, /sign in with ChatGPT/);
  assert.doesNotMatch(guarded, /id="transport-codex"/);

  cockpit.providers = [{ ...provider, transport: 'codex_cli' }];
  const ordinary = render(ProvidersView).body;
  assert.match(ordinary, /id="transport-codex"/);
  assert.match(ordinary, /value="codex_cli"/);
  assert.doesNotMatch(ordinary, /codex_guarded|Guarded Codex/);
});
