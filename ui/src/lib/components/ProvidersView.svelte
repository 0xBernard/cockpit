<script lang="ts">
  import ChatGptAccount from './ChatGptAccount.svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { formatRelativeTime } from '$lib/utils/format';
  import Icon from './Icon.svelte';
</script>

<div class="flex h-full flex-col overflow-hidden bg-[var(--bg-canvas)]">
  <header class="flex h-[50px] shrink-0 items-center justify-between border-b border-[var(--border-subtle)] px-5">
    <div class="flex items-center gap-2">
      {#if cockpit.sidebarCollapsed}
        <button
          type="button"
          class="rounded-md p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
          onclick={() => (cockpit.sidebarCollapsed = false)}
        >
          <Icon name="panel-left" size={16} />
        </button>
      {/if}
      <Icon name="cpu" size={16} class="text-[var(--accent-blue)]" />
      <h1 class="text-sm font-semibold text-[var(--text-primary)]">Providers</h1>
      {#if cockpit.isDesktop && cockpit.liveProviderIds.length}
        <button class="rounded px-2 py-1 text-xs text-[var(--accent-blue)] hover:bg-[var(--bg-hover)]" onclick={() => cockpit.setupOpen = true}>Setup guide</button>
      {/if}
    </div>

    <button
      type="button"
      class="flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
      disabled={cockpit.checkingProviderId !== null}
      onclick={() => cockpit.checkAllProvidersHealth()}
    >
      <Icon name="refresh" size={13} />
      <span>Check Health</span>
    </button>
  </header>

  <div class="flex-1 overflow-y-auto px-5 py-5">
    <div class="mx-auto grid min-w-0 max-w-[1040px] gap-4 lg:grid-cols-2">
      {#each cockpit.providers as provider (provider.id)}
        {@const checking = cockpit.checkingProviderId === provider.id}
        <section class="flex min-w-0 flex-col justify-between rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
          <div>
            <div class="flex items-start justify-between gap-3">
              <div class="flex min-w-0 items-center gap-2.5">
                <span class="h-2.5 w-2.5 rounded-full prov-dot-{provider.accent}"></span>
                <div class="min-w-0">
                  <div class="flex min-w-0 items-center gap-2">
                    <h2 class="text-sm font-semibold text-[var(--text-primary)]">{provider.name}</h2>
                    <span class="font-mono-code min-w-0 truncate rounded bg-[var(--bg-hover)] px-1.5 py-0.5 text-[0.65rem] text-[var(--text-secondary)]">
                      {provider.transport}
                    </span>
                  </div>
                  <p class="mt-0.5 text-[0.7rem] text-[var(--text-muted)]">
                    {provider.health.version ?? '—'} · {formatRelativeTime(provider.health.checked_at)}
                  </p>
                  {#if provider.enabled && provider.transport === 'codex_cli' && provider.health.reachable}
                    <p class="text-xs text-[var(--text-secondary)]">{provider.health.authenticated === true ? 'Signed in' : provider.health.authenticated === false ? 'Run codex login, then check again' : 'Login status unknown'}</p>
                  {/if}
                  {#if provider.health.message}
                    <p class="font-mono-code mt-0.5 truncate text-[0.64rem] text-[var(--text-muted)]" title={provider.health.message}>
                      {provider.health.message}
                    </p>
                  {/if}
                </div>
              </div>

              <span
                class="rounded-full px-2 py-0.5 text-[0.68rem] font-medium {!provider.enabled
                  ? 'bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'
                  : provider.health.reachable
                    ? 'bg-[var(--accent-green-soft)] text-[var(--accent-green)]'
                    : 'bg-[var(--accent-amber-soft)] text-[var(--accent-amber)]'}"
              >
                {!provider.enabled ? 'Disabled' : provider.health.reachable ? 'Online' : 'Offline'}
              </span>
            </div>

            <div class="mt-3.5 space-y-2.5 text-xs">
              {#if provider.id === 'chatgpt'}<ChatGptAccount />{/if}
              {#if provider.available_transports}
                <div>
                  <label
                    for="transport-{provider.id}"
                    class="mb-1 block text-[0.68rem] font-medium text-[var(--text-muted)]"
                  >
                    Transport
                  </label>
                  <select
                    id="transport-{provider.id}"
                    value={provider.transport}
                    onchange={(e) =>
                      cockpit.updateProviderConfig(provider.id, {
                        transport: e.currentTarget.value
                      })}
                    class="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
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
                    class="mb-1 block text-[0.68rem] font-medium text-[var(--text-muted)]"
                  >
                    Binary
                  </label>
                  <input
                    id="binary-{provider.id}"
                    type="text"
                    value={provider.binary}
                    onchange={(e) =>
                      cockpit.updateProviderConfig(provider.id, { binary: e.currentTarget.value })}
                    class="font-mono-code min-w-0 w-full truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                  />
                </div>
              {/if}

              {#if provider.base_url !== undefined}
                <div class="grid min-w-0 grid-cols-2 gap-2">
                  <div class="min-w-0">
                    <label
                      for="url-{provider.id}"
                      class="mb-1 block text-[0.68rem] font-medium text-[var(--text-muted)]"
                    >
                      Base URL
                    </label>
                    <input
                      id="url-{provider.id}"
                      type="text"
                      value={provider.base_url}
                      onchange={(e) =>
                        cockpit.updateProviderConfig(provider.id, { base_url: e.currentTarget.value })}
                      class="font-mono-code min-w-0 w-full truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                    />
                  </div>
                  <div class="min-w-0">
                    <label
                      for="env-{provider.id}"
                      class="mb-1 block text-[0.68rem] font-medium text-[var(--text-muted)]"
                    >
                      API Key Env
                    </label>
                    <input
                      id="env-{provider.id}"
                      type="text"
                      value={provider.api_key_env ?? ''}
                      onchange={(e) =>
                        cockpit.updateProviderConfig(provider.id, { api_key_env: e.currentTarget.value })}
                      class="font-mono-code min-w-0 w-full truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                    />
                  </div>
                </div>
              {/if}
            </div>

            <div class="mt-3.5 flex flex-wrap gap-1.5">
              {#each [
                ['Resume', provider.capabilities.supports_resume],
                ['Streaming', provider.capabilities.supports_streaming],
                ['Tools', provider.capabilities.supports_native_tools],
                ['MCP', provider.capabilities.supports_mcp_injection],
                ['Attachments', provider.capabilities.supports_attachments],
                ['Tool Disable', provider.capabilities.supports_tool_disable]
              ] as [label, enabled] (label)}
                <span
                  class="rounded-md border px-2 py-0.5 text-[0.66rem] {enabled
                    ? 'border-[var(--border-strong)] bg-[var(--bg-hover)] font-medium text-[var(--text-primary)]'
                    : 'border-dashed border-[var(--border-strong)] bg-transparent text-[var(--text-secondary)] line-through'}"
                >
                  {label}
                </span>
              {/each}
            </div>
          </div>

          <div class="mt-4 flex items-center justify-between border-t border-[var(--border-subtle)] pt-3">
            <span class="tabular-nums text-[0.7rem] text-[var(--text-muted)]">
              {provider.models.length} models
            </span>
            <button
              type="button"
              class="flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              disabled={checking || !provider.enabled}
              onclick={() => cockpit.checkProviderHealth(provider.id)}
            >
              <Icon name="refresh" size={12} />
              <span>{!provider.enabled ? 'Paused' : checking ? 'Checking…' : 'Check'}</span>
            </button>
          </div>
        </section>
      {/each}
    </div>
  </div>
</div>
