<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ApprovalPolicy, ThemePreference } from '$lib/types/cockpit';
  import CornerTicks from './CornerTicks.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon from './Icon.svelte';
  import Updates from './Updates.svelte';
  import WormWordmark from './WormWordmark.svelte';

  let { hasDraft }: { hasDraft: boolean } = $props();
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

    <!-- Manual sheet header -->
    <div class="relative z-10 flex items-center justify-between border-b border-[#111111] bg-[#FFFFFF] px-7 py-3.5">
      <div class="flex items-center gap-3">
        <WormWordmark width={104} class="text-[#FC3D21]" />
        <span class="h-4 w-px bg-[#111111]" aria-hidden="true"></span>
        <h2 class="nasa-title text-[19px] leading-none text-[#111111]">
          Settings
        </h2>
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

    <!-- Ruled specification body -->
    <div class="relative z-10 flex-1 space-y-5 overflow-y-auto bg-[#FFFFFF] px-7 py-5 text-[13px]">
      {#if cockpit.isDesktop && /Windows/i.test(navigator.userAgent)}<Updates {hasDraft} />{/if}
      <!-- Display Theme -->
      <section>
        <FigurePlate title="Display theme" meta={cockpit.theme.toUpperCase()} />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[#111111]">Appearance</span>
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'dark', label: 'Dark console' },
              { id: 'light', label: 'NASA manual' },
              { id: 'system', label: 'System' }
            ] as t (t.id)}
              <button
                type="button"
                class="px-3 py-1.5 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.theme === t.id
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

      <!-- Work Approval -->
      <section>
        <FigurePlate
          title="Work approval"
          meta={cockpit.defaultApprovalPolicy.toUpperCase()}
        />
        <div class="mt-3 flex flex-wrap items-center justify-between gap-3">
          <span class="nasa-title text-[14px] text-[#111111]">Execution gate policy</span>
          <div class="inline-flex border border-[#111111] divide-x divide-[#111111]">
            {#each [
              { id: 'manual', label: 'Manual' },
              { id: 'yolo', label: 'YOLO' }
            ] as p (p.id)}
              <button
                type="button"
                class="px-3.5 py-1.5 text-[12px] font-medium transition-colors duration-100 ease-out {cockpit.defaultApprovalPolicy === p.id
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

      <!-- Skill Directories -->
      <section>
        <FigurePlate
          title="Skill directories"
          meta={`${cockpit.skills.length} discovered`}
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
              class="shrink-0 bg-[#111111] px-3.5 py-1.5 text-[12px] font-medium text-white transition-colors duration-100 ease-out hover:bg-[#2C2A27] disabled:opacity-35"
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
        <div class="mt-2 divide-y divide-[#C6C2BA] border-b border-[#111111]">
          {#each SHORTCUTS as [keys, desc] (keys)}
            <div class="flex items-center justify-between py-1.5">
              <span class="text-[13px] text-[#524E48]">{desc}</span>
              <kbd
                class="mc-mono border border-[#111111] bg-[#FFFFFF] px-1.5 py-0.5 text-[10.5px] font-medium text-[#111111]"
              >
                {keys}
              </kbd>
            </div>
          {/each}
        </div>
      </section>

      <!-- Config -->
      <section>
        <FigurePlate title="~/.config/cockpit/config.toml">
          {#snippet right()}
            <button
              type="button"
              class="flex items-center gap-1 border border-[#111111] bg-white px-2.5 py-0.5 text-[11px] font-medium text-[#111111] transition-colors duration-100 ease-out hover:bg-[#111111] hover:text-white"
              onclick={copyConfig}
            >
              <Icon name={copiedConfig ? 'check' : 'copy'} size={10} />
              <span>{copiedConfig ? 'Copied' : 'Copy'}</span>
            </button>
          {/snippet}
        </FigurePlate>
        <pre
          class="mc-mono mt-2.5 overflow-x-auto border border-[#111111] bg-[#F6F5F1] p-3 text-[11.5px] leading-relaxed text-[#111111]">{configTomlPreview}</pre>
      </section>
    </div>
  </div>
</div>
