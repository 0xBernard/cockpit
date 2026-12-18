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

test('consult preserves 504 timeout_kind, timeout_source, partial_output, actual, decision, and session', async () => {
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
