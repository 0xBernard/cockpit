<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ApprovalPolicy, ThemePreference } from '$lib/types/cockpit';
  import Icon from './Icon.svelte';

  let copiedConfig = $state(false);

  let configTomlPreview = $derived.by(() => {
    return cockpit.providers
      .map((p) => {
        const lines = [`[providers.${p.id}]`, `transport = "${p.transport}"`];
        if (p.binary) lines.push(`binary = "${p.binary}"`);
        if (p.base_url) lines.push(`base_url = "${p.base_url}"`);
        if (p.api_key_env) lines.push(`api_key_env = "${p.api_key_env}"`);
        if (p.default_effort) lines.push(`default_effort = "${p.default_effort}"`);
        return lines.join('\n');
      })
      .join('\n\n');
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
  class="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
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
    class="relative z-10 flex max-h-[86vh] w-full max-w-[560px] flex-col overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
    style="box-shadow: var(--shadow-popover);"
  >
    <div class="flex items-center justify-between border-b border-[var(--border-subtle)] px-5 py-3.5">
      <div class="flex items-center gap-2">
        <Icon name="settings" size={16} class="text-[var(--accent-blue)]" />
        <h2 class="text-sm font-semibold text-[var(--text-primary)]">Settings</h2>
      </div>
      <button
        type="button"
        class="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        onclick={() => (cockpit.settingsOpen = false)}
      >
        <Icon name="x" size={16} />
      </button>
    </div>

    <div class="flex-1 space-y-5 overflow-y-auto p-5 text-xs">
      <section class="flex items-center justify-between gap-4">
        <h3 class="font-semibold text-[var(--text-primary)]">Theme</h3>
        <div class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
          {#each ['dark', 'light', 'system'] as t (t)}
            <button
              type="button"
              class="rounded-md px-3 py-1 capitalize transition {cockpit.theme === t
                ? 'bg-[var(--bg-active)] font-medium text-[var(--text-primary)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
              onclick={() => cockpit.setTheme(t as ThemePreference)}
            >
              {t}
            </button>
          {/each}
        </div>
      </section>

      <section class="flex items-center justify-between gap-4 border-t border-[var(--border-subtle)] pt-4">
        <h3 class="font-semibold text-[var(--text-primary)]">Work Approval</h3>
        <div class="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
          {#each [
            { id: 'manual', label: 'Manual' },
            { id: 'yolo', label: 'YOLO' }
          ] as p (p.id)}
            <button
              type="button"
              class="rounded-md px-3 py-1 transition {cockpit.defaultApprovalPolicy === p.id
                ? 'bg-[var(--bg-active)] font-medium text-[var(--text-primary)]'
                : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'}"
              onclick={() => (cockpit.defaultApprovalPolicy = p.id as ApprovalPolicy)}
            >
              {p.label}
            </button>
          {/each}
        </div>
      </section>

      <section class="border-t border-[var(--border-subtle)] pt-4">
        <h3 class="mb-2 font-semibold text-[var(--text-primary)]">Shortcuts</h3>
        <div class="divide-y divide-[var(--border-subtle)] rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
          {#each SHORTCUTS as [keys, desc] (keys)}
            <div class="flex items-center justify-between px-3 py-2">
              <span class="text-[var(--text-secondary)]">{desc}</span>
              <kbd class="font-mono-code rounded border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[0.68rem] text-[var(--text-primary)]">
                {keys}
              </kbd>
            </div>
          {/each}
        </div>
      </section>

      <section class="border-t border-[var(--border-subtle)] pt-4">
        <div class="mb-2 flex items-center justify-between">
          <h3 class="font-mono-code font-semibold text-[var(--text-primary)]">
            ~/.config/cockpit/config.toml
          </h3>
          <button
            type="button"
            class="flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[0.7rem] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            onclick={copyConfig}
          >
            <Icon name={copiedConfig ? 'check' : 'copy'} size={12} />
            <span>{copiedConfig ? 'Copied' : 'Copy'}</span>
          </button>
        </div>
        <pre class="font-mono-code overflow-x-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-code)] p-3 text-[0.72rem] leading-relaxed text-[var(--text-secondary)]">{configTomlPreview}</pre>
      </section>
    </div>
  </div>
</div>
