<script lang="ts">
  import { allowedConfig } from '$lib/modelPolicy';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type {
    ApprovalPolicy,
    DeadlineConfig,
    ThemePreference,
    TimeoutsConfig,
    ToolLimitBehavior,
    ToolLimitsConfig
  } from '$lib/types/cockpit';
  import CornerTicks from './CornerTicks.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import Updates from './Updates.svelte';
  import WormWordmark from './WormWordmark.svelte';

  let { hasDraft }: { hasDraft: boolean } = $props();
  let copiedConfig = $state(false);
  let newSkillDir = $state('');
  let savingTimeouts = $state(false);
  let draftTimeouts = $state<TimeoutsConfig>(structuredClone($state.snapshot(cockpit.timeouts)));
  let savingToolLimits = $state(false);
  let draftToolLimits = $state<ToolLimitsConfig>(
    structuredClone($state.snapshot(cockpit.toolLimits))
  );

  $effect(() => {
    draftTimeouts = structuredClone($state.snapshot(cockpit.timeouts));
  });

  $effect(() => {
    draftToolLimits = structuredClone($state.snapshot(cockpit.toolLimits));
  });

  const PROFILE_KEYS = $derived.by(() => {
    const keys = Object.keys(cockpit.permissionProfiles);
    return keys.length > 0
      ? keys
      : ['read_only', 'workspace_edit_supervised', 'workspace_full', 'yolo'];
  });

  const selectedDefaultProfile = $derived.by(() => {
    const name = cockpit.defaultPermissionProfile;
    return name ? cockpit.permissionProfiles[name] ?? null : null;
  });

  const TIMEOUT_STAGES: Array<{ key: keyof Omit<TimeoutsConfig, 'providers'>; label: string }> = [
    { key: 'acp_prompt', label: 'ACP Prompt' },
    { key: 'board_consultation', label: 'Board Consultation' },
    { key: 'swarm_planning', label: 'Swarm Planning' },
    { key: 'swarm_worker', label: 'Swarm Worker' },
    { key: 'swarm_verifier', label: 'Swarm Verifier' },
    { key: 'provider_default', label: 'Provider Default' }
  ];

  function parseOptionalSecs(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const n = Math.floor(Number(trimmed));
    return Number.isFinite(n) && n >= 0 ? n : null;
  }

  function updateStageDeadline(
    stage: keyof Omit<TimeoutsConfig, 'providers'>,
    field: keyof DeadlineConfig,
    raw: string
  ) {
    draftTimeouts = {
      ...draftTimeouts,
      [stage]: {
        ...draftTimeouts[stage],
        [field]: parseOptionalSecs(raw)
      }
    };
  }

  async function saveTimeouts() {
    savingTimeouts = true;
    try {
      await cockpit.updateTimeouts(draftTimeouts);
    } finally {
      savingTimeouts = false;
    }
  }

  function parsePositiveRounds(raw: string, fallback: number): number {
    const trimmed = raw.trim();
    if (!trimmed) return fallback;
    const n = Math.floor(Number(trimmed));
    return Number.isFinite(n) && n >= 1 ? n : fallback;
  }

  async function saveToolLimits() {
    savingToolLimits = true;
    try {
      await cockpit.saveToolLimits(draftToolLimits);
    } finally {
      savingToolLimits = false;
    }
  }

  function submitSkillDir(e: SubmitEvent) {
    e.preventDefault();
    if (!newSkillDir.trim()) return;
    void cockpit.addSkillDir(newSkillDir);
    newSkillDir = '';
  }

  let configTomlPreview = $derived.by(() => {
    const blocks: string[] = [];
    if (cockpit.defaultPermissionProfile) {
      blocks.push(`default_permission_profile = "${cockpit.defaultPermissionProfile}"`);
    }
    if (cockpit.skillDirs.length > 0) {
      const dirs = cockpit.skillDirs.map((d) => `"${d.replace(/\\/g, '\\\\')}"`).join(', ');
      blocks.push(`skill_dirs = [${dirs}]`);
    }
    const timeoutLines = ['[timeouts]'];
    for (const s of TIMEOUT_STAGES) {
      const d = draftTimeouts[s.key];
      const parts: string[] = [];
      if (d?.inactivity_secs != null) parts.push(`inactivity_secs = ${d.inactivity_secs}`);
      if (d?.total_secs != null) parts.push(`total_secs = ${d.total_secs}`);
      if (parts.length) {
        timeoutLines.push(`${s.key} = { ${parts.join(', ')} }`);
      }
    }
    if (timeoutLines.length > 1) {
      blocks.push(timeoutLines.join('\n'));
    }
    blocks.push(
      [
        '[tool_limits]',
        `default_max_rounds = ${draftToolLimits.default_max_rounds}`,
        `board_consultation_max_rounds = ${draftToolLimits.board_consultation_max_rounds}`,
        `swarm_worker_max_rounds = ${draftToolLimits.swarm_worker_max_rounds}`,
        `swarm_verifier_max_rounds = ${draftToolLimits.swarm_verifier_max_rounds}`,
        `on_limit = "${draftToolLimits.on_limit}"`,
        `require_explicit_worker_status = ${draftToolLimits.require_explicit_worker_status}`
      ].join('\n')
    );
    if (
      cockpit.budgetDefaults.max_tokens != null ||
      cockpit.budgetDefaults.max_cost_usd != null ||
      cockpit.budgetDefaults.max_elapsed_secs != null
    ) {
      const bLines = ['[budgets]'];
      if (cockpit.budgetDefaults.max_tokens != null) {
        bLines.push(`max_tokens = ${cockpit.budgetDefaults.max_tokens}`);
      }
      if (cockpit.budgetDefaults.max_cost_usd != null) {
        bLines.push(`max_cost_usd = ${cockpit.budgetDefaults.max_cost_usd}`);
      }
      if (cockpit.budgetDefaults.max_elapsed_secs != null) {
        bLines.push(`max_elapsed_secs = ${cockpit.budgetDefaults.max_elapsed_secs}`);
      }
      bLines.push(`warning_threshold_pct = ${cockpit.budgetDefaults.warning_threshold_pct}`);
      bLines.push(`stop_threshold_pct = ${cockpit.budgetDefaults.stop_threshold_pct}`);
      bLines.push(`unavailable_telemetry_policy = "${cockpit.budgetDefaults.unavailable_telemetry_policy}"`);
      blocks.push(bLines.join('\n'));
    }
    for (const p of cockpit.providers.filter(allowedConfig)) {
      const lines = [`[providers.${p.id}]`, `transport = "${p.transport}"`];
      if (!p.enabled) lines.push(`enabled = false`);
      if (p.name) lines.push(`display_name = "${p.name}"`);
      if (p.billing_mode) lines.push(`billing_mode = "${p.billing_mode}"`);
      if (p.binary) lines.push(`binary = "${p.binary}"`);
      if (p.base_url) lines.push(`base_url = "${p.base_url}"`);
      if (p.api_key_env) lines.push(`api_key_env = "${p.api_key_env}"`);
      if (p.api_key_file) lines.push(`api_key_file = "${p.api_key_file.replace(/\\/g, '\\\\')}"`);
      if (p.default_effort) lines.push(`default_effort = "${p.default_effort}"`);
      if (p.credits_balance_usd !== null && p.credits_balance_usd !== undefined) {
        lines.push(`credits_balance_usd = ${p.credits_balance_usd}`);
      }
      if (p.timeouts && (p.timeouts.inactivity_secs != null || p.timeouts.total_secs != null)) {
        const tp: string[] = [];
        if (p.timeouts.inactivity_secs != null) tp.push(`inactivity_secs = ${p.timeouts.inactivity_secs}`);
        if (p.timeouts.total_secs != null) tp.push(`total_secs = ${p.timeouts.total_secs}`);
        lines.push(`timeouts = { ${tp.join(', ')} }`);
      }
      if (p.tool_limits && (p.tool_limits.max_rounds != null || p.tool_limits.on_limit != null)) {
        const tl: string[] = [];
        if (p.tool_limits.max_rounds != null) tl.push(`max_rounds = ${p.tool_limits.max_rounds}`);
        if (p.tool_limits.on_limit != null) tl.push(`on_limit = "${p.tool_limits.on_limit}"`);
        lines.push(`tool_limits = { ${tl.join(', ')} }`);
      }
      blocks.push(lines.join('\n'));
    }
    return blocks.join('\n\n');
  });

  async function copyConfig() {
    try {
      await navigator.clipboard.writeText(configTomlPreview);
      copiedConfig = true;
      setTimeout(() => (copiedConfig = false), 1500);
    } catch {
      cockpit.pushToast('Clipboard unavailable.', 'warning');
    }
  }

  const SHORTCUTS = [
    ['Ctrl + K', 'Command Palette'],
    ['Ctrl + M', 'Model Selector'],
    ['Ctrl + N', 'New Chat'],
    ['Ctrl + Shift + N', 'New Project Session'],
    ['Ctrl + B', 'Toggle Sidebar'],
    ['Ctrl + \\', 'Toggle Inspector'],
    ['Esc', 'Stop / Close']
  ];
</script>

<div
  class="fixed inset-0 z-50 flex items-center justify-center p-4"
  style="background: var(--backdrop-overlay);"
  role="dialog"
  aria-modal="true"
  aria-label="Settings"
>
  <button
    type="button"
    class="fixed inset-0 cursor-default"
    aria-label="Close"
    onclick={() => (cockpit.settingsOpen = false)}
  ></button>

  <div
    class="bg-[var(--bg-surface)] text-[var(--text-primary)] relative z-10 flex max-h-[88vh] w-full max-w-[700px] flex-col overflow-hidden border border-[var(--border-strong)]"
  >
    <div class="h-[4px] w-full shrink-0 bg-[var(--accent-red)]" aria-hidden="true"></div>

    <div class="pointer-events-none absolute inset-x-0 top-[4px] bottom-0 z-20" aria-hidden="true">
      <CornerTicks inset={7} size={8} />
    </div>

    <div class="relative z-10 flex items-center justify-between border-b border-[var(--border-strong)] bg-[var(--bg-surface)] px-7 py-3.5">
      <div class="flex items-center gap-3">
        <WormWordmark width={104} class="text-[var(--accent-red)]" />
        <span class="h-4 w-px bg-[var(--border-strong)]" aria-hidden="true"></span>
        <h2 class="nasa-title text-[19px] leading-none text-[var(--text-primary)]">
          Settings
        </h2>
      </div>

      <button
        type="button"
        class="border border-[var(--border-strong)] bg-[var(--bg-surface)] p-1.5 text-[var(--text-primary)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-bg)] hover:text-[var(--btn-primary-text)]"
        aria-label="Close settings"
        onclick={() => (cockpit.settingsOpen = false)}
      >
        <Icon name="x" size={14} />
      </button>
    </div>

    <div class="relative z-10 flex-1 space-y-5 overflow-y-auto bg-[var(--bg-surface)] px-7 py-5 text-[13px]">
      {#if cockpit.isDesktop && /Windows/i.test(navigator.userAgent)}<Updates {hasDraft} />{/if}
      <!-- Display Theme -->
      <section>
        <FigurePlate title="Display theme" meta={cockpit.theme.toUpperCase()} />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[var(--text-primary)]">Appearance</span>
          <div class="inline-flex border border-[var(--border-strong)] divide-x divide-[var(--border-strong)]">
            {#each [
              { id: 'dark', label: 'Dark' },
              { id: 'light', label: 'Light' },
              { id: 'system', label: 'System' }
            ] as t (t.id)}
              <button
                type="button"
                class="px-3 py-1.5 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.theme === t.id
                  ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
                  : 'bg-[var(--bg-input)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
                aria-pressed={cockpit.theme === t.id}
                onclick={() => cockpit.setTheme(t.id as ThemePreference)}
              >
                {t.label}
              </button>
            {/each}
          </div>
        </div>
      </section>

      <!-- Work Approval -->
      <section>
        <FigurePlate
          title="Work approval"
          meta={cockpit.defaultApprovalPolicy.toUpperCase()}
        />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[var(--text-primary)]">Execution gate policy</span>
          <div class="inline-flex border border-[var(--border-strong)] divide-x divide-[var(--border-strong)]">
            {#each [
              { id: 'manual', label: 'Manual' },
              { id: 'yolo', label: 'YOLO' }
            ] as p (p.id)}
              <button
                type="button"
                class="px-3.5 py-1.5 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.defaultApprovalPolicy === p.id
                  ? p.id === 'yolo'
                    ? 'bg-[var(--btn-danger-bg)] text-[var(--btn-danger-text)]'
                    : 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
                  : 'bg-[var(--bg-input)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
                aria-pressed={cockpit.defaultApprovalPolicy === p.id}
                onclick={() => (cockpit.defaultApprovalPolicy = p.id as ApprovalPolicy)}
              >
                {p.label}
              </button>
            {/each}
          </div>
        </div>
        {#if cockpit.isDesktop && cockpit.activeSession.id}
          <button type="button" class="mt-3 text-xs text-[var(--accent-blue)] hover:underline"
            onclick={() => cockpit.clearApprovals()}>Clear saved tool approvals for this chat</button>
        {/if}

        <div class="mt-3 border-t border-[var(--line-muted)] pt-3">
          <div class="flex flex-wrap items-center justify-between gap-3">
            <div>
              <span class="nasa-title text-[14px] text-[var(--text-primary)]">Default permission profile</span>
              <p class="text-[11px] text-[var(--text-secondary)]">Enforced fail-closed when strict enforcement is active.</p>
            </div>
            <select
              aria-label="Default permission profile"
              value={cockpit.defaultPermissionProfile ?? ''}
              onchange={(e) =>
                void cockpit.savePermissionProfiles({
                  default_profile: e.currentTarget.value || null
                })}
              class="mc-mono border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none"
            >
              <option value="">Auto (mode-based)</option>
              {#each PROFILE_KEYS as key (key)}
                <option value={key}>{key}</option>
              {/each}
            </select>
          </div>
          {#if selectedDefaultProfile}
            <div class="mt-2 rounded border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[11px]">
              <p class="text-[var(--text-secondary)]">{selectedDefaultProfile.description}</p>
              <div class="mc-mono mt-1.5 flex flex-wrap gap-1.5 text-[10px]">
                <span>READ:{selectedDefaultProfile.workspace_read.toUpperCase()}</span>
                <span>WRITE:{selectedDefaultProfile.workspace_write.toUpperCase()}</span>
                <span>DEL:{selectedDefaultProfile.workspace_delete_move.toUpperCase()}</span>
                <span>SHELL:{selectedDefaultProfile.shell.toUpperCase()}</span>
                <span>NET:{selectedDefaultProfile.network.toUpperCase()}</span>
                <span>MCP:{selectedDefaultProfile.external_mcp.toUpperCase()}</span>
                <span>GIT-W:{selectedDefaultProfile.git_write.toUpperCase()}</span>
                <span>{selectedDefaultProfile.strict_enforcement ? 'STRICT' : 'PERMISSIVE'}</span>
              </div>
            </div>
          {/if}
        </div>
      </section>

      <!-- Desktop Notifications -->
      <section>
        <FigurePlate
          title="Desktop notifications"
          meta={cockpit.desktopNotificationsEnabled ? 'ENABLED' : 'MUTED'}
        />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <div>
            <span class="nasa-title text-[14px] text-[var(--text-primary)]">Native OS alerts</span>
            <p class="text-[11px] text-[var(--text-secondary)]">
              Notify when unfocused on completions, timeouts, tool approvals, gates, and budget limits.
            </p>
          </div>
          <label class="inline-flex cursor-pointer items-center gap-2 border border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-1.5 text-[12px]">
            <input
              type="checkbox"
              checked={cockpit.desktopNotificationsEnabled}
              onchange={(e) => cockpit.setDesktopNotifications(e.currentTarget.checked)}
              class="accent-[var(--accent-blue)]"
            />
            <span>{cockpit.desktopNotificationsEnabled ? 'On' : 'Off'}</span>
          </label>
        </div>
      </section>

      <!-- Timeouts -->
      <section>
        <FigurePlate title="Timeouts" meta="INACTIVITY & TOTAL (SECS)">
          {#snippet right()}
            <button
              type="button"
              disabled={savingTimeouts}
              onclick={saveTimeouts}
              class="border border-[var(--border-strong)] bg-[var(--btn-primary-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--btn-primary-text)] disabled:opacity-40"
            >
              {savingTimeouts ? 'Saving…' : 'Save deadlines'}
            </button>
          {/snippet}
        </FigurePlate>
        <div class="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
          {#each TIMEOUT_STAGES as stage (stage.key)}
            <div class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2">
              <div class="mc-label text-[10px] text-[var(--text-secondary)]">{stage.label}</div>
              <div class="mt-1.5 grid grid-cols-2 gap-2">
                <label class="text-[10.5px] text-[var(--text-muted)]">
                  Inactivity (s)
                  <input
                    type="number"
                    min="0"
                    value={draftTimeouts[stage.key]?.inactivity_secs ?? ''}
                    onchange={(e) => updateStageDeadline(stage.key, 'inactivity_secs', e.currentTarget.value)}
                    class="mc-mono mt-0.5 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
                  />
                </label>
                <label class="text-[10.5px] text-[var(--text-muted)]">
                  Total (s)
                  <input
                    type="number"
                    min="0"
                    value={draftTimeouts[stage.key]?.total_secs ?? ''}
                    onchange={(e) => updateStageDeadline(stage.key, 'total_secs', e.currentTarget.value)}
                    class="mc-mono mt-0.5 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
                  />
                </label>
              </div>
            </div>
          {/each}
        </div>
      </section>

      <!-- Tool Call Limits & Swarm Failure Modes -->
      <section>
        <FigurePlate
          title="Tool Call Limits & Swarm Failure Modes"
          meta={draftToolLimits.on_limit.toUpperCase()}
        >
          {#snippet right()}
            <button
              type="button"
              disabled={savingToolLimits}
              onclick={saveToolLimits}
              class="border border-[var(--border-strong)] bg-[var(--btn-primary-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--btn-primary-text)] disabled:opacity-40"
            >
              {savingToolLimits ? 'Saving…' : 'Save tool limits'}
            </button>
          {/snippet}
        </FigurePlate>
        <div class="mt-3 space-y-2.5">
          <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Default max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.default_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    default_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.default_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Board consultation max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.board_consultation_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    board_consultation_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.board_consultation_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Swarm worker max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.swarm_worker_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    swarm_worker_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.swarm_worker_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Swarm verifier max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.swarm_verifier_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    swarm_verifier_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.swarm_verifier_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-3 border border-[var(--line)] bg-[var(--bg-canvas)] p-2.5">
            <div>
              <span class="nasa-title text-[13.5px] text-[var(--text-primary)]">On tool round limit</span>
              <p class="text-[11px] text-[var(--text-secondary)]">
                Action taken when a turn or agent hits its tool-call round limit.
              </p>
            </div>
            <select
              aria-label="On tool limit behavior"
              value={draftToolLimits.on_limit}
              onchange={(e) => {
                draftToolLimits = {
                  ...draftToolLimits,
                  on_limit: e.currentTarget.value as ToolLimitBehavior
                };
              }}
              class="mc-mono border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none"
            >
              <option value="final_synthesis">Synthesize partial findings (no tools)</option>
              <option value="fail">Fail immediately</option>
              <option value="warn_only">Warn only</option>
            </select>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-3 border border-[var(--line)] bg-[var(--bg-canvas)] p-2.5">
            <div>
              <span class="nasa-title text-[13.5px] text-[var(--text-primary)]">
                Require explicit worker completion status
              </span>
              <p class="text-[11px] text-[var(--text-secondary)]">
                Mark workers unreported/failed and skip dependent verifiers when explicit terminal status is missing.
              </p>
            </div>
            <label class="inline-flex cursor-pointer items-center gap-2 border border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-1.5 text-[12px]">
              <input
                type="checkbox"
                checked={draftToolLimits.require_explicit_worker_status}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    require_explicit_worker_status: e.currentTarget.checked
                  };
                }}
                class="accent-[var(--accent-blue)]"
              />
              <span>{draftToolLimits.require_explicit_worker_status ? 'Required' : 'Optional'}</span>
            </label>
          </div>
        </div>
      </section>

      <!-- Budget & Continuation Defaults -->
      <section>
        <FigurePlate
          title="Budgets & continuation"
          meta={cockpit.continuationDefaults.enabled ? 'AUTO-CONTINUE ON' : 'MANUAL'}
        />
        <div class="mt-2.5 grid grid-cols-2 gap-2 text-[11.5px] text-[var(--text-secondary)]">
          <div class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2">
            <div class="mc-label text-[10px] text-[var(--text-muted)]">DEFAULT BUDGETS</div>
            <div class="mc-mono mt-1 space-y-0.5">
              <div>Tokens: {cockpit.budgetDefaults.max_tokens ?? 'Unlimited'}</div>
              <div>Cost: {cockpit.budgetDefaults.max_cost_usd != null ? `$${cockpit.budgetDefaults.max_cost_usd}` : 'Unlimited'}</div>
              <div>Warn / Stop: {cockpit.budgetDefaults.warning_threshold_pct}% / {cockpit.budgetDefaults.stop_threshold_pct}%</div>
              <div>Missing telemetry: {cockpit.budgetDefaults.unavailable_telemetry_policy}</div>
            </div>
          </div>
          <div class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2">
            <div class="mc-label text-[10px] text-[var(--text-muted)]">CONTINUATION DEFAULTS</div>
            <div class="mc-mono mt-1 space-y-0.5">
              <div>Max iterations: {cockpit.continuationDefaults.max_iterations}</div>
              <div>Max duration: {cockpit.continuationDefaults.max_duration_secs}s</div>
              <div>Max consecutive errors: {cockpit.continuationDefaults.max_consecutive_failures}</div>
              <div>Pause on gate: {cockpit.continuationDefaults.pause_on_human_decision ? 'Yes' : 'No'}</div>
            </div>
          </div>
        </div>
      </section>

      <!-- Skill Directories -->
      <section>
        <FigurePlate
          title="Skill directories"
          meta={`${cockpit.skills.length} discovered`}
        />
        <div class="mt-3 space-y-2">
          {#if cockpit.skillDirs.length > 0}
            <div class="divide-y divide-[var(--line-muted)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
              {#each cockpit.skillDirs as dir (dir)}
                <div class="flex items-center justify-between gap-2 px-2.5 py-1.5">
                  <span class="mc-mono truncate text-[11.5px] text-[var(--text-primary)]">
                    {dir}
                  </span>
                  <button
                    type="button"
                    class="shrink-0 p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:text-[var(--accent-red)]"
                    title="Remove skill directory"
                    aria-label="Remove {dir}"
                    onclick={() => cockpit.removeSkillDir(dir)}
                  >
                    <Icon name="x" size={12} />
                  </button>
                </div>
              {/each}
            </div>
          {/if}

          <form onsubmit={submitSkillDir} class="flex items-stretch gap-2">
            <input
              type="text"
              bind:value={newSkillDir}
              aria-label="Add skill directory path"
              class="mc-mono w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none"
            />
            <button
              type="submit"
              disabled={!newSkillDir.trim()}
              class="shrink-0 bg-[var(--btn-primary-bg)] px-3.5 py-1.5 text-[12px] font-medium text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-35"
            >
              Add
            </button>
          </form>
        </div>
      </section>

      <!-- Keybindings -->
      <section>
        <FigurePlate
          title="Keybindings"
          meta={`${SHORTCUTS.length} assigned`}
        />
        <div class="mt-2 divide-y divide-[var(--line-muted)] border-b border-[var(--border-strong)]">
          {#each SHORTCUTS as [keys, desc] (keys)}
            <div class="flex items-center justify-between py-1.5">
              <span class="text-[13px] text-[var(--text-secondary)]">{desc}</span>
              <kbd
                class="mc-mono border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--text-primary)]"
              >
                {keys}
              </kbd>
            </div>
          {/each}
        </div>
      </section>

      <!-- Tool Call Limits & Swarm Failure Modes -->
      <section>
        <FigurePlate
          title="Tool Call Limits & Swarm Failure Modes"
          meta={draftToolLimits.on_limit.toUpperCase()}
        >
          {#snippet right()}
            <button
              type="button"
              disabled={savingToolLimits}
              onclick={saveToolLimits}
              class="border border-[var(--border-strong)] bg-[var(--btn-primary-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--btn-primary-text)] disabled:opacity-40"
            >
              {savingToolLimits ? 'Saving…' : 'Save tool limits'}
            </button>
          {/snippet}
        </FigurePlate>
        <div class="mt-3 space-y-2.5">
          <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Default max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.default_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    default_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.default_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Board consultation max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.board_consultation_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    board_consultation_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.board_consultation_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Swarm worker max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.swarm_worker_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    swarm_worker_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.swarm_worker_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
            <label class="border border-[var(--line)] bg-[var(--bg-canvas)] p-2 text-[10.5px] text-[var(--text-muted)]">
              <span class="mc-label block text-[10px] text-[var(--text-secondary)]">Swarm verifier max rounds</span>
              <input
                type="number"
                min="1"
                value={draftToolLimits.swarm_verifier_max_rounds}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    swarm_verifier_max_rounds: parsePositiveRounds(
                      e.currentTarget.value,
                      draftToolLimits.swarm_verifier_max_rounds
                    )
                  };
                }}
                class="mc-mono mt-1 w-full border border-[var(--border-strong)] bg-[var(--bg-input)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none"
              />
            </label>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-3 border border-[var(--line)] bg-[var(--bg-canvas)] p-2.5">
            <div>
              <span class="nasa-title text-[13.5px] text-[var(--text-primary)]">On tool round limit</span>
              <p class="text-[11px] text-[var(--text-secondary)]">
                Action taken when a turn or agent hits its tool-call round limit.
              </p>
            </div>
            <select
              aria-label="On tool limit behavior"
              value={draftToolLimits.on_limit}
              onchange={(e) => {
                draftToolLimits = {
                  ...draftToolLimits,
                  on_limit: e.currentTarget.value as ToolLimitBehavior
                };
              }}
              class="mc-mono border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none"
            >
              <option value="final_synthesis">Synthesize partial findings (no tools)</option>
              <option value="fail">Fail immediately</option>
              <option value="warn_only">Warn only</option>
            </select>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-3 border border-[var(--line)] bg-[var(--bg-canvas)] p-2.5">
            <div>
              <span class="nasa-title text-[13.5px] text-[var(--text-primary)]">
                Require explicit worker completion status
              </span>
              <p class="text-[11px] text-[var(--text-secondary)]">
                Mark workers unreported/failed and skip dependent verifiers when explicit terminal status is missing.
              </p>
            </div>
            <label class="inline-flex cursor-pointer items-center gap-2 border border-[var(--border-strong)] bg-[var(--bg-input)] px-3 py-1.5 text-[12px]">
              <input
                type="checkbox"
                checked={draftToolLimits.require_explicit_worker_status}
                onchange={(e) => {
                  draftToolLimits = {
                    ...draftToolLimits,
                    require_explicit_worker_status: e.currentTarget.checked
                  };
                }}
                class="accent-[var(--accent-blue)]"
              />
              <span>{draftToolLimits.require_explicit_worker_status ? 'Required' : 'Optional'}</span>
            </label>
          </div>
        </div>
      </section>

      <!-- Config -->
      <section>
        <FigurePlate title="~/.config/cockpit/config.toml">
          {#snippet right()}
            <button
              type="button"
              class="flex items-center gap-1 border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-bg)] hover:text-[var(--btn-primary-text)]"
              onclick={copyConfig}
            >
              <Icon name={copiedConfig ? 'check' : 'copy'} size={10} />
              <span>{copiedConfig ? 'Copied' : 'Copy'}</span>
            </button>
          {/snippet}
        </FigurePlate>
        <pre
          class="mc-mono mt-2.5 overflow-x-auto border border-[var(--border-strong)] bg-[var(--bg-code)] p-3 text-[11.5px] leading-relaxed text-[var(--text-primary)]">{configTomlPreview}</pre>
      </section>
    </div>
  </div>
</div>
