<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import FigurePlate from './FigurePlate.svelte';
  import Icon, { type IconName } from './Icon.svelte';

  interface CommandItem {
    id: string;
    group: string;
    label: string;
    hint?: string;
    icon: IconName;
    run: () => void;
  }

  let query = $state('');
  let selectedIdx = $state(0);

  let commands = $derived.by<CommandItem[]>(() => {
    const items: CommandItem[] = [
      {
        id: 'new-work',
        group: 'Actions',
        label: 'New Project Session',
        hint: 'Ctrl+Shift+N',
        icon: 'folder',
        run: () => cockpit.createSession('work')
      },
      {
        id: 'new-chat',
        group: 'Actions',
        label: 'New Chat',
        hint: 'Ctrl+N',
        icon: 'message',
        run: () => cockpit.createSession('chat')
      },
      {
        id: 'open-usage',
        group: 'Views',
        label: 'Usage & Limits',
        icon: 'bar-chart',
        run: () => (cockpit.activeView = 'usage')
      },
      {
        id: 'open-workflows',
        group: 'Views',
        label: 'Workflow Editor (Flight Plan)',
        icon: 'layers',
        run: () => cockpit.openWorkflowEditor()
      },
      {
        id: 'open-workflow-runs',
        group: 'Views',
        label: 'Workflow runs',
        icon: 'activity',
        run: () => cockpit.openWorkflowRuns()
      },
      {
        id: 'open-providers',
        group: 'Views',
        label: 'Providers',
        icon: 'cpu',
        run: () => (cockpit.activeView = 'providers')
      },
      {
        id: 'open-settings',
        group: 'Actions',
        label: 'Settings',
        icon: 'settings',
        run: () => (cockpit.settingsOpen = true)
      },
      {
        id: 'toggle-theme',
        group: 'Actions',
        label: 'Toggle Theme',
        icon: cockpit.theme === 'light' ? 'moon' : 'sun',
        run: () => cockpit.toggleThemeQuick()
      }
    ];

    for (const wf of cockpit.workflows) {
      items.push({
        id: `wf-${wf.id}`,
        group: 'Workflows',
        label: `Start Chain: ${wf.title}`,
        hint: `${wf.step_count}S · ${wf.gate_count}G`,
        icon: 'layers',
        run: () => cockpit.openWorkflowLauncher({
          id: wf.id,
          scope: wf.scope ?? 'global',
          workspaceId: wf.workspace_id ?? cockpit.activeWorkspace?.id ?? null
        })
      });
    }

    for (const s of cockpit.sessions) {
      items.push({
        id: `sess-${s.id}`,
        group: 'Sessions',
        label: s.title,
        hint: s.mode === 'work' ? cockpit.getWorkspace(s.workspace_id)?.name ?? 'WORK' : 'CHAT',
        icon: s.mode === 'work' ? 'folder' : 'message',
        run: () => cockpit.selectSession(s.id)
      });
    }

    for (const p of cockpit.providers) {
      for (const m of p.models) {
        items.push({
          id: `model-${p.id}-${m.model_id}`,
          group: 'Models',
          label: `${p.name} · ${m.display_name}`,
          hint: p.transport,
          icon: 'sparkles',
          run: () => {
            cockpit.activeView = 'chat';
            cockpit.selectModel(p.id, m.model_id);
          }
        });
      }
    }

    const q = query.trim().toLowerCase();
    if (!q) return items.slice(0, 14);
    return items
      .filter(
        (i) =>
          i.label.toLowerCase().includes(q) ||
          i.group.toLowerCase().includes(q) ||
          (i.hint?.toLowerCase().includes(q) ?? false)
      )
      .slice(0, 16);
  });

  $effect(() => {
    if (selectedIdx >= commands.length) {
      selectedIdx = Math.max(0, commands.length - 1);
    }
  });

  function execute(item: CommandItem) {
    cockpit.commandPaletteOpen = false;
    item.run();
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      cockpit.commandPaletteOpen = false;
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (commands.length > 0) selectedIdx = (selectedIdx + 1) % commands.length;
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (commands.length > 0) selectedIdx = (selectedIdx - 1 + commands.length) % commands.length;
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const target = commands[selectedIdx];
      if (target) execute(target);
    }
  }
</script>

<div
  class="fixed inset-0 z-50 flex items-start justify-center px-4 pt-[13vh]"
  style="background: var(--backdrop-overlay);"
  role="dialog"
  aria-modal="true"
  aria-label="Command palette"
>
  <button
    type="button"
    class="fixed inset-0 cursor-default"
    aria-label="Close"
    onclick={() => (cockpit.commandPaletteOpen = false)}
  ></button>

  <div
    class="relative z-10 w-full max-w-[540px] overflow-hidden rounded-[var(--radius-dialog)] border border-[var(--border-strong)] bg-[var(--bg-elevated)]"
    style="box-shadow: var(--shadow-popover);"
  >
    <div class="bg-[var(--bg-surface)] px-3.5 py-1">
      <FigurePlate title="Commands" class="border-t-0 border-b-0" />
    </div>

    <div class="flex items-center gap-2.5 border-t border-b border-[var(--border-strong)] bg-[var(--bg-input)] px-3.5 py-2.5">
      <Icon name="terminal" size={14} class="text-[var(--accent-paper)]" />
      <!-- svelte-ignore a11y_autofocus -->
      <input
        type="text"
        autofocus
        bind:value={query}
        onkeydown={handleKeydown}
        placeholder="Type a command…"
        aria-label="Search commands"
        class="mc-well-input w-full bg-transparent text-[13.5px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
      />
      <kbd
        class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-muted)]"
      >
        ESC
      </kbd>
    </div>

    <div class="max-h-[360px] divide-y divide-[var(--line-muted)] overflow-y-auto">
      {#if commands.length === 0}
        <div class="py-6 text-center text-[12px] text-[var(--text-muted)]">
          No matching commands
        </div>
      {:else}
        {#each commands as item, idx (item.id)}
          <button
            type="button"
            class="flex w-full items-center justify-between gap-3 border-l-2 px-3.5 py-2 text-left text-xs transition-colors duration-100 ease-out {idx ===
            selectedIdx
              ? 'border-l-[var(--active-rail)] bg-[var(--bg-active)] text-[var(--text-primary)]'
              : 'border-l-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]'}"
            onmouseenter={() => (selectedIdx = idx)}
            onclick={() => execute(item)}
          >
            <span class="flex min-w-0 items-center gap-2.5">
              <Icon
                name={item.icon}
                size={13}
                class={idx === selectedIdx ? 'text-[var(--accent-paper)]' : 'text-[var(--text-muted)]'}
              />
              <span class="nasa-title truncate text-[13px] text-[var(--text-primary)]">
                {item.label}
              </span>
              <span
                class="mc-mono rounded-[var(--radius-ctrl)] border border-[var(--line)] bg-[var(--bg-surface)] px-1.5 py-0 text-[9.5px] uppercase text-[var(--text-muted)]"
              >
                {item.group}
              </span>
            </span>
            {#if item.hint}
              <span class="mc-mono shrink-0 text-[10px] uppercase text-[var(--text-muted)]">
                {item.hint}
              </span>
            {/if}
          </button>
        {/each}
      {/if}
    </div>
  </div>
</div>
