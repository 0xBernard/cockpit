<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { formatRelativeTime } from '$lib/utils/format';
  import Icon from './Icon.svelte';
</script>

<div class="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)]">
  <!-- 44px Annunciator Strip -->
  <header class="flex h-11 shrink-0 items-stretch justify-between border-b border-[var(--border-strong)] bg-[var(--bg-sidebar)]">
    <div class="flex min-w-0 items-center">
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
      {/if}
      <div class="flex items-center gap-2 px-4">
        <span class="mc-label text-[var(--text-muted)]">SYSTEM</span>
        <span class="mc-mono text-[11px] text-[var(--text-muted)]">/</span>
        <h1 class="mc-label text-[var(--text-primary)]">PROVIDERS</h1>
      </div>
    </div>

    <div class="flex shrink-0 items-stretch">
      <div class="mc-mono hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[11px] text-[var(--text-secondary)] sm:flex">
        <span
          class="mc-lamp {cockpit.healthyProviderCount > 0
            ? 'bg-[var(--accent-green)]'
            : 'bg-[var(--accent-amber)]'}"
        ></span>
        <span>ONLINE {cockpit.healthyProviderCount}/{cockpit.providers.length}</span>
      </div>

      <div class="mc-mono hidden h-full items-center gap-1.5 border-l border-[var(--line)] px-3 text-[11px] text-[var(--text-muted)] md:flex">
        <span>{cockpit.isDesktop ? 'IPC' : 'WEB'}</span>
      </div>

      <button
        type="button"
        class="mc-label flex h-full items-center gap-1.5 border-l border-[var(--line)] px-3.5 text-[10.5px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:bg-[var(--bg-hover)]"
        disabled={cockpit.checkingProviderId !== null}
        onclick={() => cockpit.checkAllProvidersHealth()}
      >
        <Icon name="refresh" size={12} class={cockpit.checkingProviderId !== null ? 'animate-spin' : ''} />
        <span>CHECK HEALTH</span>
      </button>
    </div>
  </header>

  <div class="flex-1 overflow-y-auto px-6 py-6">
    <!-- 12-col console grid with 24px gutters -->
    <div class="mx-auto grid min-w-0 max-w-[1280px] grid-cols-12 gap-6">
      <div class="col-span-12">
        <div class="mc-section-bar">
          <h2 class="mc-label text-[var(--text-primary)]">01 · REGISTERED PROVIDERS</h2>
          <span class="mc-mono text-[11px] uppercase text-[var(--text-muted)]">
            {cockpit.healthyProviderCount}/{cockpit.providers.length} REACHABLE
          </span>
        </div>
      </div>

      {#each cockpit.providers as provider (provider.id)}
        {@const checking = cockpit.checkingProviderId === provider.id}
        <section
          class="col-span-12 flex min-w-0 flex-col justify-between rounded-[var(--radius-panel)] border border-[var(--line)] bg-[var(--bg-surface)] lg:col-span-6"
        >
          <div>
            <!-- Ruled console bay header -->
            <div
              class="flex items-center justify-between gap-3 border-b border-[var(--line)] bg-[var(--bg-code-header)] px-4 py-2.5"
            >
              <div class="flex min-w-0 items-center gap-2.5">
                <span class="mc-lamp prov-dot-{provider.accent}"></span>
                <h3 class="text-[15px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]">
                  {provider.name}
                </h3>
                <span
                  class="mc-mono min-w-0 truncate rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-input)] px-1.5 py-0.5 text-[10.5px] text-[var(--text-secondary)]"
                >
                  {provider.transport}
                </span>
              </div>

              <span
                class="mc-mono inline-flex shrink-0 items-center gap-1.5 rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-[0.06em] {!provider.enabled
                  ? 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'
                  : provider.health.reachable
                    ? 'border-[var(--accent-green-border)] bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                    : 'border-[var(--accent-amber-border)] bg-[var(--accent-amber-soft)] text-[var(--accent-amber-badge)]'}"
              >
                <span
                  class="mc-lamp {!provider.enabled
                    ? 'bg-[var(--accent-amber)]'
                    : provider.health.reachable
                      ? 'bg-[var(--accent-green)]'
                      : 'bg-[var(--accent-amber)]'}"
                ></span>
                <span>
                  {!provider.enabled ? 'DISABLED' : provider.health.reachable ? 'ONLINE' : 'OFFLINE'}
                </span>
              </span>
            </div>

            <!-- Freshness & diagnostics strip -->
            <div class="border-b border-[var(--line)] px-4 py-2">
              <div class="mc-mono flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--text-muted)]">
                <span>{provider.health.version ?? '—'}</span>
                <span>CHECKED {formatRelativeTime(provider.health.checked_at).toUpperCase()}</span>
              </div>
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
              {#if provider.available_transports}
                <div>
                  <label
                    for="transport-{provider.id}"
                    class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]"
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
                    {#each provider.available_transports as t (t.id)}
                      <option value={t.id}>
                        {t.label}
                      </option>
                    {/each}
                  </select>
                </div>
              {/if}

              {#if provider.binary !== undefined}
                <div>
                  <label
                    for="binary-{provider.id}"
                    class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]"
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

              {#if provider.base_url !== undefined}
                <div class="grid min-w-0 grid-cols-2 gap-3">
                  <div class="min-w-0">
                    <label
                      for="url-{provider.id}"
                      class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]"
                    >
                      BASE URL
                    </label>
                    <input
                      id="url-{provider.id}"
                      type="text"
                      value={provider.base_url}
                      onchange={(e) =>
                        cockpit.updateProviderConfig(provider.id, { base_url: e.currentTarget.value })}
                      class="mc-mono min-w-0 w-full truncate rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-input)] px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                    />
                  </div>
                  <div class="min-w-0">
                    <label
                      for="env-{provider.id}"
                      class="mc-label mb-1 block text-[10.5px] text-[var(--text-muted)]"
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
                </div>
              {/if}

              <!-- Capabilities matrix -->
              <div class="flex flex-wrap gap-1.5 pt-1">
                {#each [
                  ['RESUME', provider.capabilities.supports_resume],
                  ['STREAM', provider.capabilities.supports_streaming],
                  ['TOOLS', provider.capabilities.supports_native_tools],
                  ['MCP', provider.capabilities.supports_mcp_injection],
                  ['ATTACH', provider.capabilities.supports_attachments],
                  ['TOOL-OFF', provider.capabilities.supports_tool_disable]
                ] as [label, enabled] (label)}
                  <span
                    class="mc-mono rounded-[var(--radius-ctrl)] border px-2 py-0.5 text-[10px] tracking-[0.04em] {enabled
                      ? 'border-[var(--border-strong)] bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]'
                      : 'border-dashed border-[var(--line)] bg-transparent text-[var(--text-muted)] line-through'}"
                  >
                    {label}
                  </span>
                {/each}
              </div>
            </div>
          </div>

          <!-- Bottom metadata action bar -->
          <div class="flex items-center justify-between border-t border-[var(--line)] bg-[var(--bg-code-header)]/50 px-4 py-2">
            <span class="mc-mono text-[11px] uppercase text-[var(--text-muted)]">
              {provider.models.length} {provider.models.length === 1 ? 'MODEL' : 'MODELS'}
            </span>
            <button
              type="button"
              class="mc-label flex items-center gap-1.5 rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 py-1 text-[10.5px] text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[var(--border-interactive)] hover:bg-[var(--bg-hover)]"
              disabled={checking || !provider.enabled}
              onclick={() => cockpit.checkProviderHealth(provider.id)}
            >
              <Icon name="refresh" size={11} class={checking ? 'animate-spin' : ''} />
              <span>{!provider.enabled ? 'PAUSED' : checking ? 'CHECKING…' : 'CHECK'}</span>
            </button>
          </div>
        </section>
      {/each}
    </div>
  </div>
</div>
