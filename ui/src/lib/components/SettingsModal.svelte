<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ApprovalPolicy, ThemePreference } from '$lib/types/cockpit';
  import Icon from './Icon.svelte';

  let copiedConfig = $state(false);
  let newSkillDir = $state('');

  function submitSkillDir(e: SubmitEvent) {
    e.preventDefault();
    if (!newSkillDir.trim()) return;
    void cockpit.addSkillDir(newSkillDir);
    newSkillDir = '';
  }

  let configTomlPreview = $derived.by(() => {
    const blocks: string[] = [];
    if (cockpit.skillDirs.length > 0) {
      const dirs = cockpit.skillDirs.map((d) => `"${d.replace(/\\/g, '\\\\')}"`).join(', ');
      blocks.push(`skill_dirs = [${dirs}]`);
    }
    for (const p of cockpit.providers) {
      const lines = [`[providers.${p.id}]`, `transport = "${p.transport}"`];
      if (p.binary) lines.push(`binary = "${p.binary}"`);
      if (p.base_url) lines.push(`base_url = "${p.base_url}"`);
      if (p.api_key_env) lines.push(`api_key_env = "${p.api_key_env}"`);
      if (p.default_effort) lines.push(`default_effort = "${p.default_effort}"`);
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

  <!-- NASA GSM 04 printout register: light paper, 1px black rules, metadata columns, single red top band, 0px radii, zero shadow -->
  <div
    class="surface-printout relative z-10 flex max-h-[88vh] w-full max-w-[660px] flex-col overflow-hidden border border-[#111111]"
  >
    <!-- Single NASA red structural index band -->
    <div class="h-[3px] w-full shrink-0 bg-[#C92618]" aria-hidden="true"></div>

    <!-- Printout metadata header bar -->
    <div class="flex items-center justify-between border-b border-[#111111] px-6 py-3.5">
      <div class="flex items-baseline gap-3">
        <h2 class="text-[16px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]">
          Settings
        </h2>
        <span class="mc-label text-[var(--text-muted)]">COCKPIT / SYSTEM SPEC</span>
      </div>

      <div class="flex items-center gap-3">
        <span class="mc-mono hidden text-[11px] text-[var(--text-muted)] sm:inline">CKP-04</span>
        <button
          type="button"
          class="border border-[var(--border-strong)] p-1 text-[var(--text-primary)] transition-colors duration-100 ease-out hover:border-[#111111] hover:bg-[#111111] hover:text-white"
          aria-label="Close settings"
          onclick={() => (cockpit.settingsOpen = false)}
        >
          <Icon name="x" size={14} />
        </button>
      </div>
    </div>

    <!-- Ruled metadata-column specification body -->
    <div class="flex-1 divide-y divide-[var(--line)] overflow-y-auto px-6 text-[13px]">
      <!-- 01 · THEME -->
      <section class="grid grid-cols-1 gap-3 py-4 sm:grid-cols-[176px_1fr] sm:items-center">
        <div>
          <h3 class="mc-label text-[var(--text-primary)]">01 · THEME</h3>
          <div class="mc-mono mt-0.5 text-[11px] uppercase text-[var(--text-muted)]">
            {cockpit.theme}
          </div>
        </div>

        <div class="flex items-center justify-start sm:justify-end">
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'dark', label: 'DARK' },
              { id: 'light', label: 'PRINTOUT' },
              { id: 'system', label: 'SYSTEM' }
            ] as t (t.id)}
              <button
                type="button"
                class="mc-label px-3 py-1.5 text-[10.5px] transition-colors duration-100 ease-out {cockpit.theme === t.id
                  ? 'bg-[#111111] text-white'
                  : 'bg-white text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
                onclick={() => cockpit.setTheme(t.id as ThemePreference)}
              >
                {t.label}
              </button>
            {/each}
          </div>
        </div>
      </section>

      <!-- 02 · WORK APPROVAL -->
      <section class="grid grid-cols-1 gap-3 py-4 sm:grid-cols-[176px_1fr] sm:items-center">
        <div>
          <h3 class="mc-label text-[var(--text-primary)]">02 · WORK APPROVAL</h3>
          <div class="mc-mono mt-0.5 text-[11px] uppercase text-[var(--text-muted)]">
            {cockpit.defaultApprovalPolicy}
          </div>
        </div>

        <div class="flex items-center justify-start sm:justify-end">
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'manual', label: 'MANUAL' },
              { id: 'yolo', label: 'YOLO' }
            ] as p (p.id)}
              <button
                type="button"
                class="mc-label px-3.5 py-1.5 text-[10.5px] transition-colors duration-100 ease-out {cockpit.defaultApprovalPolicy === p.id
                  ? p.id === 'yolo'
                    ? 'bg-[#C92618] text-white'
                    : 'bg-[#111111] text-white'
                  : 'bg-white text-[var(--text-primary)] hover:bg-[var(--bg-hover)]'}"
                onclick={() => (cockpit.defaultApprovalPolicy = p.id as ApprovalPolicy)}
              >
                {p.label}
              </button>
            {/each}
          </div>
        </div>
      </section>

      <!-- 03 · SKILL DIRECTORIES -->
      <section class="grid grid-cols-1 gap-3 py-4 sm:grid-cols-[176px_1fr]">
        <div>
          <h3 class="mc-label text-[var(--text-primary)]">03 · SKILL DIRS</h3>
          <div class="mc-mono mt-0.5 text-[11px] text-[var(--text-muted)]">
            {cockpit.skills.length} DISCOVERED
          </div>
        </div>

        <div class="space-y-2">
          {#if cockpit.skillDirs.length > 0}
            <div class="divide-y divide-[var(--line)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
              {#each cockpit.skillDirs as dir (dir)}
                <div class="flex items-center justify-between gap-2 px-2.5 py-1.5">
                  <span class="mc-mono truncate text-[11.5px] text-[var(--text-primary)]">
                    {dir}
                  </span>
                  <button
                    type="button"
                    class="shrink-0 p-0.5 text-[var(--text-muted)] transition-colors duration-100 ease-out hover:text-[#C92618]"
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
              placeholder="/path/to/skills"
              aria-label="Add skill directory path"
              class="mc-mono w-full border border-[var(--border-strong)] bg-white px-2.5 py-1.5 text-[12px] text-[var(--text-primary)] outline-none focus:border-[#111111] placeholder:text-[var(--text-muted)]"
            />
            <button
              type="submit"
              disabled={!newSkillDir.trim()}
              class="mc-label shrink-0 bg-[#111111] px-3.5 py-1.5 text-[10.5px] text-white transition-colors duration-100 ease-out hover:bg-[#2E2C29] disabled:opacity-35"
            >
              ADD
            </button>
          </form>
        </div>
      </section>

      <!-- 04 · KEYBINDINGS -->
      <section class="grid grid-cols-1 gap-3 py-4 sm:grid-cols-[176px_1fr]">
        <div>
          <h3 class="mc-label text-[var(--text-primary)]">04 · KEYBINDINGS</h3>
          <div class="mc-mono mt-0.5 text-[11px] text-[var(--text-muted)]">
            {SHORTCUTS.length} ASSIGNED
          </div>
        </div>

        <div class="divide-y divide-[var(--line)] border-t border-b border-[var(--border-strong)]">
          {#each SHORTCUTS as [keys, desc] (keys)}
            <div class="flex items-center justify-between py-1.5">
              <span class="text-[12.5px] text-[var(--text-secondary)]">{desc}</span>
              <kbd
                class="mc-mono border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[11px] text-[var(--text-primary)]"
              >
                {keys}
              </kbd>
            </div>
          {/each}
        </div>
      </section>

      <!-- 05 · CONFIG SPEC -->
      <section class="py-4">
        <div class="mc-section-bar mb-2.5">
          <h3 class="mc-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-[var(--text-primary)]">
            05 · ~/.config/cockpit/config.toml
          </h3>
          <button
            type="button"
            class="mc-label flex items-center gap-1 border border-[#111111] bg-white px-2.5 py-0.5 text-[10px] text-[#111111] transition-colors duration-100 ease-out hover:bg-[#111111] hover:text-white"
            onclick={copyConfig}
          >
            <Icon name={copiedConfig ? 'check' : 'copy'} size={11} />
            <span>{copiedConfig ? 'COPIED' : 'COPY'}</span>
          </button>
        </div>
        <pre
          class="mc-mono overflow-x-auto border border-[var(--line)] bg-[var(--bg-surface)] p-3 text-[11.5px] leading-relaxed text-[var(--text-primary)]">{configTomlPreview}</pre>
      </section>
    </div>

    <!-- Printout decimal folio footer -->
    <div
      class="flex items-center justify-between border-t border-[#111111] bg-[var(--bg-surface)] px-6 py-2"
    >
      <span class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[var(--text-muted)]">
        CONFIG PRINTOUT
      </span>
      <span class="mc-mono text-[10.5px] font-semibold text-[var(--text-primary)]">04.01</span>
    </div>
  </div>
</div>
