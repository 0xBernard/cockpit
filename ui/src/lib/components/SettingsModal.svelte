<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ApprovalPolicy, ThemePreference } from '$lib/types/cockpit';
  import { quickHashHex } from '$lib/utils/format';
  import CornerTicks from './CornerTicks.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import WormWordmark from './WormWordmark.svelte';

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

  let configChecksum = $derived(
    quickHashHex(`${configTomlPreview}:${cockpit.theme}:${cockpit.defaultApprovalPolicy}`)
      .slice(0, 4)
      .toUpperCase()
  );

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

  <!-- Literal 1976 NASA Graphics Standards Manual page (NHB 1430.2) -->
  <div
    class="surface-printout relative z-10 flex max-h-[88vh] w-full max-w-[700px] flex-col overflow-hidden border border-[#111111]"
  >
    <!-- Single NASA red 4px structural signature band -->
    <div class="h-[4px] w-full shrink-0 bg-[#FC3D21]" aria-hidden="true"></div>

    <!-- Corner registration ticks framing the manual sheet -->
    <div class="pointer-events-none absolute inset-x-0 top-[4px] bottom-0 z-20" aria-hidden="true">
      <CornerTicks inset={7} size={8} />
    </div>

    <!-- NHB 1430.2 manual sheet header -->
    <div class="relative z-10 flex items-center justify-between border-b border-[#111111] bg-[#FFFFFF] px-7 py-3.5">
      <div class="flex flex-col gap-1">
        <div class="flex items-center gap-3">
          <WormWordmark width={104} class="text-[#FC3D21]" />
          <span class="h-4 w-px bg-[#111111]" aria-hidden="true"></span>
          <h2 class="nasa-title text-[19px] leading-none text-[#111111]">
            Settings
          </h2>
        </div>
        <span class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[#58544E]">
          FLIGHT OPERATIONS CONSOLE · SYSTEM SPECIFICATION
        </span>
      </div>

      <div class="flex items-center gap-3">
        <div class="hidden text-right sm:block">
          <div class="mc-mono text-[10px] font-semibold uppercase tracking-[0.08em] text-[#111111]">
            DWG NO. CKPT-004
          </div>
          <div class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[#706B64]">
            NHB 1430.2 · REV C
          </div>
        </div>
        <button
          type="button"
          class="border border-[#111111] bg-[#FFFFFF] p-1.5 text-[#111111] transition-colors duration-100 ease-out hover:bg-[#111111] hover:text-white"
          aria-label="Close settings"
          onclick={() => (cockpit.settingsOpen = false)}
        >
          <Icon name="x" size={14} />
        </button>
      </div>
    </div>

    <!-- Ruled figure-plate specification body -->
    <div class="relative z-10 flex-1 space-y-4 overflow-y-auto bg-[#FFFFFF] px-7 py-4 text-[13px]">
      <!-- FIG. 01 — DISPLAY THEME -->
      <section>
        <FigurePlate fig="FIG. 01" title="DISPLAY THEME" meta={cockpit.theme.toUpperCase()} code="CKPT-004/01" />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[#111111]">Surface register</span>
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'dark', label: 'DARK CONSOLE' },
              { id: 'light', label: 'NASA MANUAL' },
              { id: 'system', label: 'SYSTEM' }
            ] as t (t.id)}
              <button
                type="button"
                class="mc-label px-3 py-1.5 text-[10px] transition-colors duration-100 ease-out {cockpit.theme === t.id
                  ? 'bg-[#111111] text-white'
                  : 'bg-white text-[#111111] hover:bg-[#F3F2EE]'}"
                onclick={() => cockpit.setTheme(t.id as ThemePreference)}
              >
                {t.label}
              </button>
            {/each}
          </div>
        </div>
      </section>

      <!-- FIG. 02 — WORK APPROVAL -->
      <section>
        <FigurePlate
          fig="FIG. 02"
          title="WORK APPROVAL"
          meta={cockpit.defaultApprovalPolicy.toUpperCase()}
          code="CKPT-004/02"
        />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[#111111]">Execution gate policy</span>
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'manual', label: 'MANUAL' },
              { id: 'yolo', label: 'YOLO' }
            ] as p (p.id)}
              <button
                type="button"
                class="mc-label px-3.5 py-1.5 text-[10px] transition-colors duration-100 ease-out {cockpit.defaultApprovalPolicy === p.id
                  ? p.id === 'yolo'
                    ? 'bg-[#FC3D21] text-white'
                    : 'bg-[#111111] text-white'
                  : 'bg-white text-[#111111] hover:bg-[#F3F2EE]'}"
                onclick={() => (cockpit.defaultApprovalPolicy = p.id as ApprovalPolicy)}
              >
                {p.label}
              </button>
            {/each}
          </div>
        </div>
      </section>

      <!-- FIG. 03 — SKILL DIRECTORIES -->
      <section>
        <FigurePlate
          fig="FIG. 03"
          title="SKILL DIRECTORIES"
          meta={`${cockpit.skills.length} DISCOVERED`}
          code="CKPT-004/03"
        />
        <div class="mt-3 space-y-2">
          {#if cockpit.skillDirs.length > 0}
            <div class="divide-y divide-[#C6C2BA] border border-[#111111] bg-[#FFFFFF]">
              {#each cockpit.skillDirs as dir (dir)}
                <div class="flex items-center justify-between gap-2 px-2.5 py-1.5">
                  <span class="mc-mono truncate text-[11.5px] text-[#111111]">
                    {dir}
                  </span>
                  <button
                    type="button"
                    class="shrink-0 p-0.5 text-[#706B64] transition-colors duration-100 ease-out hover:text-[#FC3D21]"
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
              class="mc-mono w-full border border-[#111111] bg-white px-2.5 py-1.5 text-[12px] text-[#111111] outline-none placeholder:text-[#706B64]"
            />
            <button
              type="submit"
              disabled={!newSkillDir.trim()}
              class="mc-label shrink-0 bg-[#111111] px-3.5 py-1.5 text-[10px] text-white transition-colors duration-100 ease-out hover:bg-[#2C2A27] disabled:opacity-35"
            >
              ADD
            </button>
          </form>
        </div>
      </section>

      <!-- FIG. 04 — KEYBINDINGS -->
      <section>
        <FigurePlate
          fig="FIG. 04"
          title="KEYBINDINGS"
          meta={`${SHORTCUTS.length} ASSIGNED`}
          code="CKPT-004/04"
        />
        <div class="mt-2 divide-y divide-[#C6C2BA] border-b border-[#111111]">
          {#each SHORTCUTS as [keys, desc] (keys)}
            <div class="flex items-center justify-between py-1">
              <span class="text-[12.5px] text-[#58544E]">{desc}</span>
              <kbd
                class="mc-mono border border-[#111111] bg-[#FFFFFF] px-1.5 py-0.5 text-[10px] font-medium text-[#111111]"
              >
                {keys}
              </kbd>
            </div>
          {/each}
        </div>
      </section>

      <!-- FIG. 05 — CONFIG SPECIFICATION -->
      <section>
        <FigurePlate fig="FIG. 05" title="~/.config/cockpit/config.toml" code="CKPT-004/05">
          {#snippet right()}
            <button
              type="button"
              class="mc-label flex items-center gap-1 border border-[#111111] bg-white px-2 py-0.5 text-[9.5px] text-[#111111] transition-colors duration-100 ease-out hover:bg-[#111111] hover:text-white"
              onclick={copyConfig}
            >
              <Icon name={copiedConfig ? 'check' : 'copy'} size={10} />
              <span>{copiedConfig ? 'COPIED' : 'COPY'}</span>
            </button>
          {/snippet}
        </FigurePlate>
        <pre
          class="mc-mono mt-2.5 overflow-x-auto border border-[#111111] bg-[#F6F5F1] p-3 text-[11.5px] leading-relaxed text-[#111111]">{configTomlPreview}</pre>
      </section>
    </div>

    <!-- Manual sheet decimal folio & checksum footer -->
    <div
      class="relative z-10 flex items-center justify-between border-t border-[#111111] bg-[#FFFFFF] px-7 py-2"
    >
      <span class="mc-mono text-[10px] uppercase tracking-[0.08em] text-[#58544E]">
        COCKPIT · CONFIG SPECIFICATION · REV C
      </span>
      <span class="mc-mono text-[10px] font-semibold uppercase tracking-[0.08em] text-[#111111]">
        FOLIO 004 · CKSM {configChecksum}
      </span>
    </div>
  </div>
</div>
