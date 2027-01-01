<script lang="ts">
  import ChatGptAccount from './ChatGptAccount.svelte';
  import AccountUsage from './AccountUsage.svelte';
  import CloudKey from './CloudKey.svelte';
  import { isCloudProfile } from './cloudProfiles';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type {
    BillingMode,
    ReasoningEffort,
    ToolLimitBehavior,
    ToolLimitPolicy
  } from '$lib/types/cockpit';
  import { formatRelativeTime, formatTokens, formatUsd } from '$lib/utils/format';
  import CornerTicks from './CornerTicks.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';

  interface ProviderPreset {
    label: string;
    id: string;
    name: string;
    transport: string;
    billing_mode: BillingMode;
    base_url: string;
    api_key_env: string;
    model_catalog: string;
  }

  const PRESETS: ProviderPreset[] = [
    {
      label: 'OpenRouter',
      id: 'openrouter',
      name: 'OpenRouter',
      transport: 'openai_compat',
      billing_mode: 'payg',
      base_url: 'https://openrouter.ai/api/v1',
      api_key_env: 'OPENROUTER_API_KEY',
      model_catalog: ''
    },
    {
      label: 'OpenAI',
      id: 'openai',
      name: 'OpenAI API',
      transport: 'openai_compat',
      billing_mode: 'payg',
      base_url: 'https://api.openai.com/v1',
      api_key_env: 'OPENAI_API_KEY',
      model_catalog: ''
    },
    {
      label: 'DeepSeek',
      id: 'deepseek',
      name: 'DeepSeek API',
      transport: 'openai_compat',
      billing_mode: 'payg',
      base_url: 'https://api.deepseek.com/v1',
      api_key_env: 'DEEPSEEK_API_KEY',
      model_catalog: ''
    },
    {
      label: 'Groq',
      id: 'groq',
      name: 'Groq',
      transport: 'openai_compat',
      billing_mode: 'payg',
      base_url: 'https://api.groq.com/openai/v1',
      api_key_env: 'GROQ_API_KEY',
      model_catalog: ''
    },
    {
      label: 'Together',
      id: 'together',
      name: 'Together AI',
      transport: 'openai_compat',
      billing_mode: 'payg',
      base_url: 'https://api.together.xyz/v1',
      api_key_env: 'TOGETHER_API_KEY',
      model_catalog: ''
    },
    {
      label: 'LM Studio',
      id: 'lmstudio',
      name: 'LM Studio',
      transport: 'openai_compat',
      billing_mode: 'local',
      base_url: 'http://localhost:1234/v1',
      api_key_env: '',
      model_catalog: ''
    }
  ];

  let addingProvider = $state(false);
  let draftName = $state('');
  let draftId = $state('');
  let idTouched = $state(false);
  let draftTransport = $state('openai_compat');
  let draftBilling = $state<BillingMode>('payg');
  let draftBaseUrl = $state('');
  let draftBinary = $state('');
  let draftApiKeyEnv = $state('');
  let draftApiKeyFile = $state('');
  let draftModels = $state('');
  let draftCredits = $state('');
  let draftInPrice = $state('');
  let draftOutPrice = $state('');
  let draftInactivitySecs = $state('');
  let draftTotalSecs = $state('');
  let savingNew = $state(false);
  let grokApiKeyDrafts = $state<Record<string, string>>({});

  const cardActionClass = 'rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)] disabled:opacity-40';

  function slugify(text: string): string {
    return text
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '');
  }

  function applyPreset(preset: ProviderPreset) {
    draftName = preset.name;
    draftId = preset.id;
    idTouched = false;
    draftTransport = preset.transport;
    draftBilling = preset.billing_mode;
    draftBaseUrl = preset.base_url;
    draftBinary = '';
    draftApiKeyEnv = preset.api_key_env;
    draftApiKeyFile = '';
    draftModels = preset.model_catalog;
    draftCredits = '';
    draftInPrice = '';
    draftOutPrice = '';
    draftInactivitySecs = '';
    draftTotalSecs = '';
  }

  function resetDraft() {
    draftName = '';
    draftId = '';
    idTouched = false;
    draftTransport = 'openai_compat';
    draftBilling = 'payg';
    draftBaseUrl = '';
    draftBinary = '';
    draftApiKeyEnv = '';
    draftApiKeyFile = '';
    draftModels = '';
    draftCredits = '';
    draftInPrice = '';
    draftOutPrice = '';
    draftInactivitySecs = '';
    draftTotalSecs = '';
  }

  function parseOptionalInt(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const n = Math.floor(Number(trimmed));
    return Number.isFinite(n) && n >= 0 ? n : null;
  }

  function parseOptionalPositiveInt(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const n = Math.floor(Number(trimmed));
    return Number.isFinite(n) && n >= 1 ? n : null;
  }

  function updateProviderToolLimits(
    providerId: string,
    current: ToolLimitPolicy | null | undefined,
    patch: Partial<ToolLimitPolicy>
  ) {
    const nextMax = 'max_rounds' in patch ? (patch.max_rounds ?? null) : (current?.max_rounds ?? null);
    const nextOnLimit = 'on_limit' in patch ? (patch.on_limit ?? null) : (current?.on_limit ?? null);
    void cockpit.updateProviderConfig(providerId, {
      tool_limits:
        nextMax === null && nextOnLimit === null
          ? null
          : { max_rounds: nextMax, on_limit: nextOnLimit }
    });
  }

  function parseOptionalNumber(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const n = Number(trimmed);
    return Number.isFinite(n) && n >= 0 ? n : null;
  }

  async function submitNewProvider(e: SubmitEvent) {
    e.preventDefault();
    if (savingNew) return;
    const resolvedId = (idTouched ? draftId : slugify(draftName)) || slugify(draftId);
    if (!resolvedId) {
      cockpit.pushToast('Enter a provider name or ID.', 'warning');
      return;
    }
    if (draftTransport === 'openai_compat' && !draftBaseUrl.trim()) {
      cockpit.pushToast('OpenAI-compatible providers require a Base URL.', 'warning');
      return;
    }
    savingNew = true;
    try {
      const ok = await cockpit.addProvider({
        id: resolvedId,
        name: draftName.trim() || resolvedId,
        transport: draftTransport,
        billing_mode: draftBilling,
        binary: draftTransport === 'openai_compat' ? undefined : draftBinary.trim(),
        base_url: draftTransport === 'openai_compat' ? draftBaseUrl.trim() : undefined,
        api_key_env: draftTransport === 'openai_compat' ? draftApiKeyEnv.trim() : undefined,
        api_key_file: draftTransport === 'openai_compat' ? draftApiKeyFile.trim() : undefined,
        model_catalog: draftModels
          .split(',')
          .map((m) => m.trim())
          .filter(Boolean),
        credits_balance_usd: draftBilling === 'payg' ? parseOptionalNumber(draftCredits) : null,
        input_price_per_mtok: draftBilling === 'payg' ? parseOptionalNumber(draftInPrice) : null,
        output_price_per_mtok: draftBilling === 'payg' ? parseOptionalNumber(draftOutPrice) : null,
        timeouts:
          parseOptionalInt(draftInactivitySecs) !== null || parseOptionalInt(draftTotalSecs) !== null
            ? {
                inactivity_secs: parseOptionalInt(draftInactivitySecs),
                total_secs: parseOptionalInt(draftTotalSecs)
              }
            : null
      });
      if (ok) {
        resetDraft();
        addingProvider = false;
      }
    } finally {
      savingNew = false;
    }
  }
</script>

<div class="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)]">
  <!-- 44px Annunciator Strip -->
  <header class="flex h-11 shrink-0 items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-sidebar)]">
    <div class="flex min-w-0 items-stretch">
      {#if cockpit.sidebarCollapsed}
        <button
          type="button"
          class="flex h-full shrink-0 items-center justify-center border-r border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          title="Expand sidebar (Ctrl+B)"
          aria-label="Expand sidebar"
          onclick={() => (cockpit.sidebarCollapsed = false)}
        >
          <Icon name="panel-left" size={15} />
        </button>
        <div class="hidden h-full shrink-0 items-center border-r border-[var(--line)] px-3 sm:flex">
          <WormWordmark width={68} class="text-[var(--nasa-red)]" />
        </div>
      {/if}
      <div class="flex items-center gap-2 px-4">
        <span class="mc-label text-[var(--text-muted)]">SYSTEM</span>
        <span class="mc-mono text-[11px] text-[var(--text-muted)]">·</span>
        <h1 class="nasa-title text-[14.5px] text-[var(--text-primary)]">Providers</h1>
        {#if cockpit.isDesktop && cockpit.liveProviderIds.length}
          <button class="mc-label px-2 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]" onclick={() => cockpit.setupOpen = true}>Setup guide</button>
        {/if}
      </div>
    </div>

    <div class="flex shrink-0 items-stretch">
      <div class="mc-mono hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[11px] uppercase tracking-[0.04em] text-[var(--text-secondary)] sm:flex">
        <span
          class="mc-lamp {cockpit.healthyProviderCount > 0
            ? 'bg-[var(--accent-green)]'
            : 'bg-[var(--accent-amber)]'}"
        ></span>
        <span>ONLINE · {cockpit.healthyProviderCount}/{cockpit.providers.length}</span>
      </div>

      <button
        type="button"
        class="flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3.5 text-[12px] font-medium transition-colors duration-100 ease-out {addingProvider
          ? 'bg-[var(--btn-primary-bg)] text-[var(--btn-primary-text)]'
          : 'text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
        onclick={() => (addingProvider = !addingProvider)}
      >
        <Icon name="plus" size={13} />
        <span>Add provider</span>
      </button>

      <button
        type="button"
        class="flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3.5 text-[12px] font-medium text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        disabled={cockpit.checkingProviderId !== null}
        onclick={() => cockpit.checkAllProvidersHealth()}
      >
        <Icon name="refresh" size={12} class={cockpit.checkingProviderId !== null ? 'animate-spin' : ''} />
        <span>Check health</span>
      </button>

      <button
        type="button"
        class="flex h-full items-center justify-center border-l border-[var(--line)] px-3 text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        title="Back to chat (Esc)"
        aria-label="Close Providers"
        onclick={() => (cockpit.activeView = 'chat')}
      >
        <Icon name="x" size={15} />
      </button>
    </div>
  </header>

  <div class="nasa-grid-canvas relative min-h-0 flex-1 overflow-hidden">
    <CornerTicks inset={10} size={11} />

    <div class="relative z-10 h-full overflow-y-auto px-6 py-6 nasa-manual-pad">
      <!-- 12-col console grid with 24px gutters -->
      <div class="mx-auto grid min-w-0 max-w-[1280px] grid-cols-12 gap-6">
        {#if addingProvider}
          <section class="col-span-12 rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
            <div class="flex items-center justify-between border-b border-[var(--line)] bg-[var(--bg-code-header)] px-4 py-2.5">
              <div class="flex items-center gap-2">
                <Icon name="plus" size={13} class="text-[var(--accent-paper)]" />
                <h2 class="nasa-title text-[14.5px] text-[var(--text-primary)]">
                  Add alternative provider
                </h2>
              </div>
              <button
                type="button"
                class="rounded-[var(--radius-ctrl)] p-1 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                aria-label="Cancel adding provider"
                onclick={() => (addingProvider = false)}
              >
                <Icon name="x" size={13} />
              </button>
            </div>

            <form onsubmit={submitNewProvider} class="space-y-4 p-4">
              <!-- Quick presets -->
              <div class="flex flex-wrap items-center gap-1.5">
                <span class="mc-label mr-1 text-[10.5px] text-[var(--text-muted)]">PRESETS</span>
                {#each PRESETS as preset (preset.id)}
                  <button
                    type="button"
                    class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[11.5px] font-medium text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                    onclick={() => applyPreset(preset)}
                  >
                    {preset.label}
                  </button>
                {/each}
              </div>

              <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
                <div>
                  <label for="new-prov-name" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Display name
                  </label>
                  <input
                    id="new-prov-name"
                    type="text"
                    required
                    bind:value={draftName}
                    oninput={() => {
                      if (!idTouched) draftId = slugify(draftName);
                    }}
                    class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>

                <div>
                  <label for="new-prov-id" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Config ID
                  </label>
                  <input
                    id="new-prov-id"
                    type="text"
                    required
                    bind:value={draftId}
                    oninput={() => (idTouched = true)}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>

                <div>
                  <label for="new-prov-transport" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Transport
                  </label>
                  <select
                    id="new-prov-transport"
                    bind:value={draftTransport}
                    onchange={() => {
                      if (draftTransport !== 'openai_compat') {
                        draftBilling = 'subscription';
                      }
                    }}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  >
                    <option value="openai_compat">openai_compat (HTTP API)</option>
                    <option value="codex_cli">codex_cli</option>
                    <option value="opencode_cli">opencode_cli</option>
                    <option value="agy_acp">agy_acp</option>
                  </select>
                </div>

                <div>
                  <label for="new-prov-billing" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Billing model
                  </label>
                  <select
                    id="new-prov-billing"
                    bind:value={draftBilling}
                    class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  >
                    <option value="payg">PAYG (Spend &amp; credits)</option>
                    <option value="subscription">Subscription (Limits)</option>
                    <option value="local">Local / Free</option>
                  </select>
                </div>
              </div>

              {#if draftTransport === 'openai_compat'}
                <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <div>
                    <label for="new-prov-url" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      Base URL
                    </label>
                    <input
                      id="new-prov-url"
                      type="text"
                      required
                      bind:value={draftBaseUrl}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                  <div>
                    <label for="new-prov-env" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      API key env var
                    </label>
                    <input
                      id="new-prov-env"
                      type="text"
                      bind:value={draftApiKeyEnv}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                  <div>
                    <label for="new-prov-file" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      API key file (optional)
                    </label>
                    <input
                      id="new-prov-file"
                      type="text"
                      bind:value={draftApiKeyFile}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                </div>
              {:else}
                <div>
                  <label for="new-prov-bin" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    CLI binary
                  </label>
                  <input
                    id="new-prov-bin"
                    type="text"
                    bind:value={draftBinary}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>
              {/if}

              <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
                <div class={draftBilling === 'payg' ? 'lg:col-span-1' : 'sm:col-span-2 lg:col-span-4'}>
                  <label for="new-prov-models" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Fallback models (comma-separated)
                  </label>
                  <input
                    id="new-prov-models"
                    type="text"
                    bind:value={draftModels}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>

                {#if draftBilling === 'payg'}
                  <div>
                    <label for="new-prov-credits" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      Credits balance ($ USD)
                    </label>
                    <input
                      id="new-prov-credits"
                      type="number"
                      step="0.01"
                      min="0"
                      bind:value={draftCredits}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                  <div>
                    <label for="new-prov-in-price" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      Input $/1M tok
                    </label>
                    <input
                      id="new-prov-in-price"
                      type="number"
                      step="0.01"
                      min="0"
                      bind:value={draftInPrice}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                  <div>
                    <label for="new-prov-out-price" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                      Output $/1M tok
                    </label>
                    <input
                      id="new-prov-out-price"
                      type="number"
                      step="0.01"
                      min="0"
                      bind:value={draftOutPrice}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                {/if}
              </div>

              <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label for="new-prov-inactivity" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Inactivity timeout (secs, optional)
                  </label>
                  <input
                    id="new-prov-inactivity"
                    type="number"
                    min="0"
                    bind:value={draftInactivitySecs}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>
                <div>
                  <label for="new-prov-total" class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]">
                    Total timeout (secs, optional)
                  </label>
                  <input
                    id="new-prov-total"
                    type="number"
                    min="0"
                    bind:value={draftTotalSecs}
                    class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                  />
                </div>
              </div>

              <div class="flex items-center justify-end gap-2 border-t border-[var(--line)] pt-3">
                <button
                  type="button"
                  class="rounded-[var(--radius-ctrl)] border border-[var(--line)] px-3 py-1.5 text-[12px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  onclick={() => {
                    resetDraft();
                    addingProvider = false;
                  }}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={savingNew || !draftName.trim()}
                  class="flex items-center gap-1.5 rounded-[var(--radius-ctrl)] bg-[var(--btn-primary-bg)] px-3.5 py-1.5 text-[12px] font-semibold text-[var(--btn-primary-text)] transition-colors duration-100 ease-out hover:bg-[var(--btn-primary-hover)] disabled:opacity-40"
                >
                  <Icon name="plus" size={12} />
                  <span>{savingNew ? 'Saving…' : 'Add provider'}</span>
                </button>
              </div>
            </form>
          </section>
        {/if}

        <div class="col-span-12">
          <FigurePlate
            title="Registered providers"
            meta={`${cockpit.healthyProviderCount}/${cockpit.providers.length} ready`}
            class="bg-[var(--bg-canvas)] px-2"
          />
        </div>

        {#each cockpit.providers as provider (provider.id)}
          {@const checking = cockpit.checkingProviderId === provider.id}
          {@const billing = cockpit.getProviderUsageSummary(provider.id)}
          {@const status = cockpit.providerStatus(provider)}
          {@const flow = cockpit.grokOAuthProviderId === provider.id ? cockpit.grokOAuth : null}
          <section
            class="col-span-12 flex min-w-0 flex-col justify-between rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)] lg:col-span-6"
          >
            <div>
              <!-- Provider bay header -->
              <div
                class="flex items-center justify-between gap-3 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-4 py-2.5"
              >
                <div class="flex min-w-0 items-center gap-2.5">
                  <span class="mc-lamp prov-dot-{provider.accent}"></span>
                  <h3 class="nasa-title truncate text-[15.5px] text-[var(--text-primary)]">
                    {provider.name}
                  </h3>
                  <span
                    class="mc-mono min-w-0 truncate rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-secondary)]"
                  >
                    {provider.transport === 'codex_guarded' ? 'Guarded Codex' : provider.transport}
                  </span>
                </div>

                <div class="flex shrink-0 items-center gap-1.5">
                  <span
                    class="mc-mono inline-flex shrink-0 items-center gap-1.5 rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-[0.06em] {!provider.enabled
                      ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
                      : status === 'READY'
                        ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                        : 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'}"
                  >
                    <span
                      class="mc-lamp {!provider.enabled
                        ? 'bg-[var(--accent-amber)]'
                        : status === 'READY'
                          ? 'bg-[var(--accent-green)]'
                          : 'bg-[var(--accent-amber)]'}"
                    ></span>
                    <span>
                      {status === 'NO KEY' ? 'No key' : status === 'SIGN IN' ? 'Sign in' : status}
                    </span>
                  </span>

                  {#if !provider.is_builtin}
                    <button
                      type="button"
                      class="rounded-[var(--radius-ctrl)] border border-transparent p-1 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:border-[var(--accent-red-border)] hover:bg-[var(--accent-red-soft)] hover:text-[var(--accent-red)]"
                      title="Remove provider"
                      aria-label="Remove {provider.name}"
                      onclick={() => cockpit.removeProvider(provider.id)}
                    >
                      <Icon name="trash" size={12} />
                    </button>
                  {/if}
                </div>
              </div>

              <!-- Diagnostics & live PAYG / usage readout -->
              <div class="border-b border-[var(--line)] px-4 py-2">
                <div class="mc-mono flex flex-wrap items-center justify-between gap-2 text-[10.5px] uppercase tracking-[0.04em] text-[var(--text-muted)]">
                  <span>{provider.health.version ?? 'VERSION —'}</span>
                  <span>{provider.health.stale ? 'STALE' : 'CHECKED'} · {provider.health.checked_at ? formatRelativeTime(provider.health.checked_at) : 'Awaiting probe'}{provider.health.models_stale ? ' · Model list stale' : ''}</span>
                </div>
                {#if provider.enabled && (provider.transport === 'codex_cli' || provider.transport === 'codex_guarded') && provider.health.reachable}
                  <p class="mt-1 text-xs text-[var(--text-secondary)]">{provider.health.authenticated === true ? 'Signed in' : provider.health.authenticated === false ? 'Login required' : 'Login status unknown'}</p>
                {/if}
                {#if provider.health.message}
                  <p
                    class="mc-mono mt-1 truncate text-[11px] text-[var(--text-secondary)]"
                    title={provider.health.message}
                  >
                    {provider.health.message}
                  </p>
                {/if}
              </div>

              <!-- Configuration fields -->
              <div class="space-y-3 p-4 text-xs">
                {#if provider.transport === 'grok_oauth'}
                  <div class="space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] p-2.5">
                    <p class="text-[var(--text-secondary)]">Sign in with xAI to use your Grok subscription’s weekly pool.</p>
                    <div class="flex flex-wrap items-center gap-2">
                      {#if flow?.state !== 'pending' && flow?.state !== 'failed'}
                        <button
                          type="button"
                          class={cardActionClass}
                          disabled={cockpit.grokOAuthBusy || !provider.enabled}
                          onclick={() => cockpit.startGrokOAuth(provider.id)}
                        >
                          {provider.health.authenticated ? 'Reconnect' : 'Sign in with Grok'}
                        </button>
                      {/if}
                      {#if provider.health.authenticated}
                        <button
                          type="button"
                          class={cardActionClass}
                          disabled={cockpit.grokOAuthBusy || !provider.enabled}
                          onclick={() => cockpit.logoutGrokOAuth(provider.id)}
                        >
                          Sign out
                        </button>
                      {/if}
                    </div>
                    {#if flow?.state === 'pending'}
                      {@const verificationUri = flow.verification_uri_complete ?? flow.verification_uri}
                      <div class="space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] p-2.5">
                        {#if verificationUri}
                          <a
                            href={verificationUri}
                            target="_blank"
                            rel="noopener noreferrer"
                            class="font-medium text-[var(--accent-blue)] hover:underline"
                          >Open xAI sign-in</a>
                        {/if}
                        {#if flow.user_code}
                          <p class="text-[var(--text-secondary)]">
                            Enter code <code class="mc-mono select-all font-semibold text-[var(--text-primary)]">{flow.user_code}</code>
                          </p>
                        {/if}
                        <div class="flex flex-wrap items-center justify-between gap-2">
                          <p role="status" class="text-[var(--text-secondary)]">Waiting for approval…</p>
                          <button type="button" class={cardActionClass} onclick={() => cockpit.dismissGrokOAuth()}>
                            Dismiss
                          </button>
                        </div>
                      </div>
                    {:else if flow?.state === 'failed'}
                      <div class="flex flex-wrap items-center gap-2">
                        <p role="status" class="text-[var(--accent-red)]">{flow.error ?? 'Grok sign-in failed.'}</p>
                        <button
                          type="button"
                          class={cardActionClass}
                          disabled={cockpit.grokOAuthBusy || !provider.enabled}
                          onclick={() => cockpit.startGrokOAuth(provider.id)}
                        >
                          Try again
                        </button>
                      </div>
                    {/if}
                    {#if provider.enabled && provider.health.authenticated}
                      <AccountUsage quota={billing.quota} />
                    {/if}
                  </div>
                {:else if provider.transport === 'grok_api'}
                  <div class="space-y-2 rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] p-2.5">
                    <p class="text-[var(--text-secondary)]">Metered xAI API credits (separate from subscription pools). Uses Responses API; grok-5-beta requires team API beta access.</p>
                    <a
                      href="https://console.x.ai"
                      target="_blank"
                      rel="noopener noreferrer"
                      class="font-medium text-[var(--accent-blue)] hover:underline"
                    >Get a key at console.x.ai</a>
                    <form
                      class="flex flex-wrap items-center gap-2"
                      onsubmit={async (e) => {
                        e.preventDefault();
                        const saved = await cockpit.saveGrokApiKey(provider.id, grokApiKeyDrafts[provider.id] ?? '');
                        if (saved) delete grokApiKeyDrafts[provider.id];
                      }}
                    >
                      <input
                        type="password"
                        bind:value={grokApiKeyDrafts[provider.id]}
                        aria-label="xAI API key"
                        placeholder="Paste xAI API key"
                        autocomplete="off"
                        spellcheck="false"
                        disabled={cockpit.apiKeySaving}
                        class="mc-mono min-w-0 flex-1 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      />
                      <button
                        type="submit"
                        class={cardActionClass}
                        disabled={cockpit.apiKeySaving || !grokApiKeyDrafts[provider.id]?.trim()}
                      >
                        Save key
                      </button>
                      {#if provider.health.authenticated}
                        <button
                          type="button"
                          class={cardActionClass}
                          disabled={cockpit.apiKeySaving}
                          onclick={() => cockpit.clearGrokApiKey(provider.id)}
                        >
                          Clear stored key
                        </button>
                      {/if}
                    </form>
                  </div>
                {/if}

                {#if provider.transport === 'codex_guarded'}
                  <p class="text-[var(--text-secondary)]">
                    Enable Guarded Codex in the daemon configuration file on Unix.
                    Run <code>codex login</code> on the daemon host and sign in with ChatGPT.
                  </p>
                {:else if provider.available_transports}
                  <div>
                    <label
                      for="transport-{provider.id}"
                      class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                    >
                      TRANSPORT
                    </label>
                    <select
                      id="transport-{provider.id}"
                      value={provider.transport}
                      onchange={(e) =>
                        cockpit.updateProviderConfig(provider.id, {
                          transport: e.currentTarget.value
                        })}
                      class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    >
                      {#each provider.available_transports.filter(t => t.id !== 'codex_guarded') as t (t.id)}
                        <option value={t.id}>
                          {t.label}
                        </option>
                      {/each}
                    </select>
                  </div>
                {/if}

                {#if provider.binary !== undefined && provider.transport !== 'openai_compat'}
                  <div>
                    <label
                      for="binary-{provider.id}"
                      class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                    >
                      BINARY
                    </label>
                    <input
                      id="binary-{provider.id}"
                      type="text"
                      value={provider.binary}
                      onchange={(e) =>
                        cockpit.updateProviderConfig(provider.id, { binary: e.currentTarget.value })}
                      class="mc-mono min-w-0 w-full truncate rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                {/if}

                {#if provider.transport === 'chatgpt_plan' && provider.enabled}
                  <ChatGptAccount {provider} />
                {:else if provider.transport === 'codex_cli' && provider.enabled}
                  {#if cockpit.canLoginCli(provider) && provider.health.authenticated !== true}
                    <button class="font-medium text-[var(--accent-blue)]"
                      onclick={() => cockpit.loginCli(provider).catch(e => cockpit.pushToast(String(e), 'error'))}>
                      Sign in with CLI
                    </button>
                  {/if}
                  <div class="flex items-center justify-between">
                    <span>Codex account limits</span>
                    <button class="text-[var(--accent-blue)]" disabled={cockpit.checkingQuotas}
                      onclick={() => cockpit.refreshQuotas()}>{cockpit.checkingQuotas ? 'Refreshing…' : 'Refresh'}</button>
                  </div>
                  <AccountUsage quota={billing.quota} />
                {:else if isCloudProfile(provider)}
                  <CloudKey {provider} />
                {:else if provider.transport !== 'codex_guarded' && (provider.transport === 'openai_compat' || provider.base_url !== undefined)}
                  <div class="grid min-w-0 grid-cols-2 gap-3">
                    <div class="col-span-2 min-w-0 sm:col-span-1">
                      <label
                        for="url-{provider.id}"
                        class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                      >
                        BASE URL
                      </label>
                      <input
                        id="url-{provider.id}"
                        type="text"
                        value={provider.base_url ?? ''}
                        onchange={(e) =>
                          cockpit.updateProviderConfig(provider.id, { base_url: e.currentTarget.value })}
                        class="mc-mono min-w-0 w-full truncate rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      />
                    </div>
                    <div class="col-span-2 min-w-0 sm:col-span-1">
                      <label
                        for="billing-{provider.id}"
                        class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                      >
                        BILLING
                      </label>
                      <select
                        id="billing-{provider.id}"
                        value={provider.billing_mode}
                        onchange={(e) =>
                          cockpit.updateProviderConfig(provider.id, {
                            billing_mode: e.currentTarget.value as BillingMode
                          })}
                        class="w-full rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      >
                        <option value="payg">PAYG (Spend &amp; credits)</option>
                        <option value="local">Local / Free</option>
                        <option value="subscription">Subscription (Limits)</option>
                      </select>
                    </div>
                    {#if provider.transport !== 'grok_oauth'}
                      <div class="min-w-0">
                        <label
                          for="env-{provider.id}"
                          class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                        >
                          API KEY ENV
                        </label>
                        <input
                          id="env-{provider.id}"
                          type="text"
                          value={provider.api_key_env ?? ''}
                          onchange={(e) =>
                            cockpit.updateProviderConfig(provider.id, { api_key_env: e.currentTarget.value })}
                          class="mc-mono min-w-0 w-full truncate rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                        />
                      </div>
                    {/if}
                    {#if provider.transport !== 'grok_oauth' && provider.transport !== 'grok_api'}
                      <div class="min-w-0">
                        <label
                          for="file-{provider.id}"
                          class="mc-label mb-1 block text-[10px] text-[var(--text-muted)]"
                        >
                          API KEY FILE
                        </label>
                        <input
                          id="file-{provider.id}"
                          type="text"
                          value={provider.api_key_file ?? ''}
                          onchange={(e) =>
                            cockpit.updateProviderConfig(provider.id, { api_key_file: e.currentTarget.value })}
                          class="mc-mono min-w-0 w-full truncate rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                        />
                      </div>
                    {/if}
                  </div>
                {/if}

                {#if provider.billing_mode === 'payg'}
                  <div class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] p-2.5 space-y-2">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <span class="mc-label text-[10px] text-[var(--text-secondary)]">
                        PAYG SPEND &amp; CREDITS
                      </span>
                      <span class="mc-mono text-[11px] text-[var(--text-primary)]">
                        Spent {formatUsd(billing.spendUsd)}
                        {#if billing.creditsRemainingUsd !== null}
                          <span class="text-[var(--text-muted)]"> · </span>
                          <span class="text-[var(--accent-green)]">{formatUsd(billing.creditsRemainingUsd)} left</span>
                        {/if}
                        {#if billing.isLiveCredits}
                          <span class="ml-1 text-[10px] text-[var(--text-muted)]">(live)</span>
                        {/if}
                      </span>
                    </div>
                    <div class="grid grid-cols-3 gap-2">
                      <div>
                        <label for="credits-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                          Credits ($)
                        </label>
                        <input
                          id="credits-{provider.id}"
                          type="number"
                          step="0.01"
                          min="0"
                          value={provider.credits_balance_usd ?? ''}
                          onchange={(e) =>
                            cockpit.updateProviderConfig(provider.id, {
                              credits_balance_usd: parseOptionalNumber(e.currentTarget.value)
                            })}
                          class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                        />
                      </div>
                      <div>
                        <label for="in-rate-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                          In $/1M
                        </label>
                        <input
                          id="in-rate-{provider.id}"
                          type="number"
                          step="0.01"
                          min="0"
                          value={provider.input_price_per_mtok ?? ''}
                          onchange={(e) =>
                            cockpit.updateProviderConfig(provider.id, {
                              input_price_per_mtok: parseOptionalNumber(e.currentTarget.value)
                            })}
                          class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                        />
                      </div>
                      <div>
                        <label for="out-rate-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                          Out $/1M
                        </label>
                        <input
                          id="out-rate-{provider.id}"
                          type="number"
                          step="0.01"
                          min="0"
                          value={provider.output_price_per_mtok ?? ''}
                          onchange={(e) =>
                            cockpit.updateProviderConfig(provider.id, {
                              output_price_per_mtok: parseOptionalNumber(e.currentTarget.value)
                            })}
                          class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                        />
                      </div>
                    </div>
                  </div>
                {/if}

                <!-- Per-provider default reasoning effort & tool limits -->
                <div class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] p-2.5 space-y-2">
                  <div class="mc-label text-[10px] text-[var(--text-secondary)]">REASONING &amp; TOOL CALL LIMITS</div>
                  <div class="grid grid-cols-1 gap-2 sm:grid-cols-3">
                    <div>
                      <label for="effort-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                        Default effort
                      </label>
                      <select
                        id="effort-{provider.id}"
                        value={provider.default_effort ?? ''}
                        onchange={(e) => {
                          const val = e.currentTarget.value as ReasoningEffort | '';
                          void cockpit.updateProviderConfig(provider.id, {
                            default_effort: val || undefined
                          });
                        }}
                        class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      >
                        <option value="">unset</option>
                        <option value="low">low</option>
                        <option value="medium">medium</option>
                        <option value="high">high</option>
                        <option value="xhigh">xhigh</option>
                      </select>
                    </div>
                    <div>
                      <label for="tool-rounds-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                        Max rounds
                      </label>
                      <input
                        id="tool-rounds-{provider.id}"
                        type="number"
                        min="1"
                        placeholder="Default"
                        value={provider.tool_limits?.max_rounds ?? ''}
                        onchange={(e) =>
                          updateProviderToolLimits(provider.id, provider.tool_limits, {
                            max_rounds: parseOptionalPositiveInt(e.currentTarget.value)
                          })}
                        class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      />
                    </div>
                    <div>
                      <label for="tool-limit-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                        On limit
                      </label>
                      <select
                        id="tool-limit-{provider.id}"
                        value={provider.tool_limits?.on_limit ?? ''}
                        onchange={(e) => {
                          const val = e.currentTarget.value as ToolLimitBehavior | '';
                          updateProviderToolLimits(provider.id, provider.tool_limits, {
                            on_limit: val || null
                          });
                        }}
                        class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      >
                        <option value="">Default</option>
                        <option value="final_synthesis">Synthesize partial findings</option>
                        <option value="fail">Fail immediately</option>
                        <option value="warn_only">Warn only</option>
                      </select>
                    </div>
                  </div>
                </div>

                <!-- Per-provider timeout deadlines -->
                <div class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] p-2.5 space-y-1.5">
                  <div class="mc-label text-[10px] text-[var(--text-secondary)]">TIMEOUT DEADLINES (SECS)</div>
                  <div class="grid grid-cols-2 gap-2">
                    <div>
                      <label for="timeout-inact-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                        Inactivity (s)
                      </label>
                      <input
                        id="timeout-inact-{provider.id}"
                        type="number"
                        min="0"
                        placeholder="Default"
                        value={provider.timeouts?.inactivity_secs ?? ''}
                        onchange={(e) => {
                          const nextInact = parseOptionalInt(e.currentTarget.value);
                          const nextTotal = provider.timeouts?.total_secs ?? null;
                          cockpit.updateProviderConfig(provider.id, {
                            timeouts:
                              nextInact === null && nextTotal === null
                                ? null
                                : { inactivity_secs: nextInact, total_secs: nextTotal }
                          });
                        }}
                        class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      />
                    </div>
                    <div>
                      <label for="timeout-total-{provider.id}" class="mc-mono mb-0.5 block text-[9.5px] uppercase text-[var(--text-muted)]">
                        Total (s)
                      </label>
                      <input
                        id="timeout-total-{provider.id}"
                        type="number"
                        min="0"
                        placeholder="Default"
                        value={provider.timeouts?.total_secs ?? ''}
                        onchange={(e) => {
                          const nextTotal = parseOptionalInt(e.currentTarget.value);
                          const nextInact = provider.timeouts?.inactivity_secs ?? null;
                          cockpit.updateProviderConfig(provider.id, {
                            timeouts:
                              nextInact === null && nextTotal === null
                                ? null
                                : { inactivity_secs: nextInact, total_secs: nextTotal }
                          });
                        }}
                        class="mc-mono w-full rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-2 py-1 text-[11.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                      />
                    </div>
                  </div>
                </div>

                <!-- Capabilities matrix -->
                <div class="flex flex-wrap gap-1.5 pt-1">
                  {#each [
                    ['RESUME', provider.capabilities.supports_resume],
                    ['STREAM', provider.capabilities.supports_streaming],
                    ['TOOLS', provider.capabilities.supports_native_tools],
                    ['MCP', provider.capabilities.supports_mcp_injection],
                    ['ATTACH', provider.capabilities.supports_attachments],
                    ['TOOL-OFF', provider.capabilities.supports_tool_disable],
                    ['RO-SANDBOX', provider.capabilities.supports_readonly_sandbox],
                    ...(provider.capabilities.sandbox
                      ? ([
                          ['FS-BOUND', provider.capabilities.sandbox.enforces_filesystem_boundary],
                          ['NET-ISO', provider.capabilities.sandbox.enforces_network_isolation],
                          ['GIT-LOCK', provider.capabilities.sandbox.enforces_git_restrictions],
                          ['SHELL-ALLOW', provider.capabilities.sandbox.enforces_shell_allowlist],
                          ['PATH-GUARD', provider.capabilities.sandbox.enforces_protected_paths]
                        ] as Array<[string, boolean]>)
                      : [])
                  ] as [label, enabled] (label)}
                    <span
                      class="mc-mono rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10px] tracking-[0.04em] {enabled
                        ? 'border-[var(--border-strong)] bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]'
                        : 'border-dashed border-[var(--line-muted)] bg-transparent text-[var(--text-muted)] line-through'}"
                    >
                      {label}
                    </span>
                  {/each}
                </div>

                {#if provider.capabilities.sandbox?.limitations?.length}
                  <div class="rounded-[var(--radius-ctrl)] border border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] px-2.5 py-2 text-[11px] text-[var(--accent-amber-badge)]">
                    <div class="mc-label mb-1 text-[9.5px] font-semibold">SANDBOX LIMITATIONS</div>
                    <ul class="list-disc space-y-0.5 pl-4">
                      {#each provider.capabilities.sandbox.limitations as lim}
                        <li>{lim}</li>
                      {/each}
                    </ul>
                  </div>
                {/if}
              </div>
            </div>

            <!-- Bottom metadata action bar -->
            <div class="flex items-center justify-between border-t border-[var(--line)] bg-[var(--bg-code-header)]/50 px-4 py-2">
              <span class="mc-mono text-[10.5px] uppercase tracking-[0.04em] text-[var(--text-muted)]">
                {provider.models.length} {provider.models.length === 1 ? 'MODEL' : 'MODELS'} · {provider.id.toUpperCase()}
                {#if billing.turns > 0}
                  · {billing.turns}T ({formatTokens(billing.totalTokens)})
                {/if}
              </span>
              <div class="flex items-center gap-1.5">
                {#if cockpit.canInstallCli(provider)}
                  <button class="mc-label px-2 py-1 hover:bg-[var(--bg-hover)]"
                    disabled={!!cockpit.installingProviderId || checking}
                    onclick={() => cockpit.installCli(provider).catch(e => cockpit.pushToast(String(e), 'error'))}>
                    {cockpit.installingProviderId === provider.id ? 'Installing…' : 'Install CLI'}
                  </button>
                {/if}
                <button
                  type="button"
                  class="rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-secondary)] transition-colors duration-100 ease-out hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  onclick={() =>
                    cockpit.updateProviderConfig(provider.id, { enabled: !provider.enabled })}
                >
                  {provider.enabled ? 'Disable' : 'Enable'}
                </button>
                <button
                  type="button"
                  class="flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)]"
                  disabled={checking || !provider.enabled}
                  onclick={() => cockpit.checkProviderHealth(provider.id)}
                >
                  <Icon name="refresh" size={11} class={checking ? 'animate-spin' : ''} />
                  <span>{!provider.enabled ? 'Paused' : checking ? 'Checking…' : 'Check'}</span>
                </button>
              </div>
            </div>
          </section>
        {/each}
      </div>
    </div>
  </div>
</div>
