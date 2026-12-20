<script lang="ts">
  import CloudKey from './CloudKey.svelte';
  import ChatGptAccount from './ChatGptAccount.svelte';
  import { isCloudProfile } from './cloudProfiles';
  import { onMount } from 'svelte';
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import type { ProviderProfile } from '$lib/types/cockpit';
  import Icon from './Icon.svelte';

  const tour = [
    {
      icon: 'message', title: 'One chat, several models',
      body: 'Start a plan with Gemini, then switch to Codex to implement it. The new model can receive earlier messages. Start a new chat to keep conversations separate.',
      action: 'Press Ctrl + M to switch models. Choose Consult to ask for a second opinion while keeping your current model in charge.'
    },
    {
      icon: 'layers', title: 'Carry decisions across chats',
      body: 'Save a decision once and reuse it across sessions. Keep project notes in their workspace or share a preference across Cockpit.',
      action: 'Open Wiki & Memory → New page. Save a page called Build steps, then type [[Build steps]] in a prompt. Choose Context to preview the outgoing text.'
    },
    {
      icon: 'bot', title: 'Delegate across providers',
      body: 'Your lead model can call models from other providers as subagents or assign them tasks. For example, Codex can ask Gemini to review a patch while it works on the tests.',
      action: 'Open Board → Assign role. Name the role Reviewer, choose Gemini and save its instructions. Ask Codex to consult the reviewer, or send a task directly with Ask Reviewer. Advisers can receive shared memory and use their provider quota.'
    },
    {
      icon: 'git-branch', title: 'Split work across a team',
      body: 'A swarm divides a task among parallel workers, then asks verifiers to check their results. Each model call can count toward your usage.',
      action: 'Try /swarm Review this plan for risks and missing tests. Open Board to follow assignments and results.'
    },
    {
      icon: 'folder', title: 'Move from planning to code',
      body: 'Use Chat to explore an idea. In Work mode, editing swarm workers each get a separate branch and worktree. Start from a clean Git repository. Review pending changes on Board before integrating them.',
      action: 'Use the + beside Projects to add a workspace. Try /swarm --read-only Review this project. To keep chatting while a team works, open Board → Run a background swarm.'
    },
    {
      icon: 'layers', title: 'Chain skills into a workflow',
      body: 'Turn a repeated process into a Flight Plan. One skill can draft a change, a second can review its output, and a Human Gate can pause the run for your decision.',
      action: 'Open Workflows and create a plan. Select + Skill twice, choose an Attached skill for each, and connect the first output to the next step’s inputs. Select + Gate, then save and run the plan in your project.'
    }
  ] as const;
  let step = $state(localStorage.getItem('cockpit.setup.v1') ? tour.length : 0);

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let providerId = $state('');
  let modelId = $state('');
  let choices = $state<Array<{ provider: string; model: string }>>([]);
  let lead = $state('');
  let keyEnv = $state('');
  let keyFile = $state('');
  let checking = $state(false);
  let saving = $state(false);
  let checkFailed = $state(false);
  let error = $state('');
  const providers = $derived(cockpit.providers.filter(p =>
    cockpit.liveProviderIds.includes(p.id)
  ));
  const selected = $derived(providers.find(p => p.id === providerId));
  const host = $derived(cockpit.daemonMode?.startsWith('remote') ? 'the daemon host' : 'this computer');
  const ready = $derived(!checkFailed && selected && cockpit.canTryProvider(selected));
  const connected = $derived(choices.flatMap(choice => {
    const p = providers.find(p => p.id === choice.provider);
    const model = p?.models.find(m => m.model_id === choice.model);
    return p && model && cockpit.canTryProvider(p)
      ? [{ ...choice, key: JSON.stringify([choice.provider, choice.model]), label: name(p) + ' · ' + (model.display_name || model.model_id) }] : [];
  }));
  onMount(() => dialog.showModal());

  function name(p: ProviderProfile) {
    if (p.transport === 'agy_acp') return 'Gemini · Antigravity ACP';
    if (p.transport === 'agy_cli') return 'Antigravity · CLI';
    if (p.transport === 'codex_guarded') return 'Guarded Codex';
    if (p.transport === 'codex_cli') return 'Codex · CLI';
    if (p.transport === 'chatgpt_plan') return 'ChatGPT · Direct';
    return p.name;
  }

  function status(p: ProviderProfile) {
    if (!p.enabled && isCloudProfile(p)) return 'Connect';
    return cockpit.providerStatus(p);
  }

  function choose(p?: ProviderProfile) {
    checkFailed = false;
    providerId = p?.id ?? '';
    modelId = p?.models[0]?.model_id ?? '';
    error = '';
    keyEnv = p?.api_key_env ?? '';
    keyFile = p?.api_key_file ?? '';
    heading?.focus();
    if (p && cockpit.canInstallCli(p)) void refresh(p, 'install');
  }

  async function refresh(p: ProviderProfile, action: 'check' | 'install' | 'login' | 'enable' | 'acp' | 'key' = 'check') {
    checking = true;
    error = '';
    try {
      if (action === 'install') await cockpit.installCli(p);
      else if (action === 'login') await cockpit.loginCli(p);
      else if (action === 'enable') await cockpit.updateProviderConfig(p.id, { enabled: true });
      else if (action === 'acp') await cockpit.updateProviderConfig(p.id, { transport: 'agy_acp' });
      else if (action === 'key') {
        await cockpit.updateProviderConfig(p.id, { api_key_env: keyEnv.trim(), api_key_file: keyFile.trim() });
        void cockpit.refreshQuotas();
      } else await cockpit.checkProviderHealth(p.id);
      checkFailed = false;
      if (!p.models.some(m => m.model_id === modelId)) modelId = p.models[0]?.model_id ?? '';
    } catch (e) {
      checkFailed = true;
      error = String(e);
      modelId = '';
    } finally {
      checking = false;
    }
  }

  function finish(view?: 'chat' | 'providers') {
    if (view) cockpit.activeView = view;
    cockpit.setupOpen = false;
    localStorage.setItem('cockpit.setup.v1', 'done');
  }

  function addModel() {
    if (!selected || !ready || checking || !modelId) return;
    if (!choices.some(c => c.provider === providerId && c.model === modelId)) {
      choices.push({ provider: providerId, model: modelId });
    }
    if (!connected.some(c => c.key === lead)) lead = connected[0]?.key ?? '';
    choose();
  }

  async function start() {
    const choice = connected.find(c => c.key === lead) ?? connected[0];
    if (!choice || saving || checking) return;
    saving = true;
    try {
      if (await cockpit.selectModel(choice.provider, choice.model)) finish('chat');
      else error = 'Could not save this model. Check the daemon connection and try again.';
    } finally {
      saving = false;
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="setup-heading" oncancel={(e) => saving ? e.preventDefault() : finish()}
  class="m-auto max-h-[90vh] w-[520px] max-w-[94vw] rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-6 text-sm text-[var(--text-primary)] shadow-2xl backdrop:bg-black/60">
  {#if step < tour.length}
    {@const slide = tour[step]}
    <div class="flex items-center justify-between text-xs">
      <span class="font-semibold tracking-widest text-[var(--accent-blue)]">COCKPIT TOUR / {step + 1} OF {tour.length}</span>
      <button onclick={() => step = tour.length}>Skip tour</button>
    </div>
    <div class="mt-5 flex gap-1" aria-hidden="true">
      {#each tour as _, i}
        <div class="h-1 flex-1 rounded-full" style:background={i <= step ? 'var(--accent-blue)' : 'var(--border-strong)'}></div>
      {/each}
    </div>
    <div aria-live="polite" class="mt-6">
      <Icon name={slide.icon} size={28} class="text-[var(--accent-blue)]" />
      <h1 id="setup-heading" class="my-3 text-xl font-semibold">{slide.title}</h1>
      <p class="leading-relaxed text-[var(--text-secondary)]">{slide.body}</p>
      <p class="my-5 rounded-lg bg-[var(--bg-canvas)] p-4 leading-relaxed">{slide.action}</p>
    </div>
    <div class="flex items-center justify-between">
      <button class="disabled:invisible" disabled={!step} onclick={() => step--}>Back</button>
      <button class="rounded-lg bg-[var(--btn-primary-bg)] px-4 py-2 font-semibold text-[var(--btn-primary-text)]" onclick={() => step++}>
        {step === tour.length - 1 ? 'Set up providers' : 'Next'}
      </button>
    </div>
  {:else}
  <div class="flex items-center justify-between text-xs">
    <span class="font-semibold tracking-widest text-[var(--accent-blue)]">COCKPIT / PROVIDERS</span>
    <button disabled={saving} onclick={() => finish()}>Skip for now</button>
  </div>
  <h1 bind:this={heading} tabindex="-1" id="setup-heading" class="mt-4 text-xl font-semibold outline-none">
    {selected ? name(selected) : 'Set up providers'}
  </h1>
  {#if !selected}
    <p class="mt-1 text-[var(--text-secondary)]">
      Choose a provider to check its connection on {host}. You can set up more than one.
    </p>
    <div class="my-5 grid gap-2">
      {#each providers as p (p.id)}
        <button class="flex items-center justify-between gap-3 rounded-lg border border-[var(--border-subtle)] p-3 text-left hover:bg-[var(--bg-hover)]"
          disabled={saving} onclick={() => choose(p)}>
          <span class="font-medium">{name(p)}{#if connected.some(c => c.provider === p.id)} ✓{/if}</span>
          <span class="text-xs text-[var(--text-secondary)]">{cockpit.canInstallCli(p) ? 'Setup required' : status(p)} ›</span>
        </button>
      {:else}
        <p>Enable a provider on {host} to get started.</p>
      {/each}
    </div>
    {#if connected.length}
      <label for="setup-lead" class="font-medium">Starting model</label>
      <div class="mt-2 mb-4 flex gap-2">
        <select id="setup-lead" bind:value={lead} disabled={saving}
          class="min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2">
          {#each connected as choice (choice.key)}
            <option value={choice.key}>{choice.label}</option>
          {/each}
        </select>
        <button disabled={saving || !cockpit.activeSession.id} onclick={start}
          class="rounded-lg bg-[var(--btn-primary-bg)] px-4 py-2 font-semibold text-[var(--btn-primary-text)] disabled:opacity-40">
          {saving ? 'Saving…' : 'Next'}
        </button>
      </div>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
    <button disabled={saving} class="text-[var(--accent-blue)]" onclick={() => finish('providers')}>Configure providers</button>
    <button disabled={saving} class="ml-4 text-[var(--text-secondary)]" onclick={() => step = 0}>Replay tour</button>
    <p class="mt-3 text-xs text-[var(--text-muted)]">Reopen this guide from Providers anytime.</p>
  {:else}
    <div class="my-4 rounded-lg border border-[var(--border-subtle)] p-3">
      {#if isCloudProfile(selected)}
        {@const profile = selected}
        <CloudKey provider={profile} onconnected={() => choose(profile)} />
      {:else}
      <div class="flex justify-between gap-2 font-medium">
        <span aria-live="polite">{cockpit.installingProviderId === selected.id ? 'Installing…' : checking ? 'Checking…' : checkFailed ? 'Unavailable' : status(selected)}</span>
        <button class="text-[var(--accent-blue)]" disabled={!selected.enabled || checking || saving} onclick={() => selected && refresh(selected)}>Check again</button>
      </div>
      <p class="mt-2 text-xs leading-relaxed text-[var(--text-secondary)]">
        {#if selected.transport === 'agy_acp' || selected.transport === 'agy_cli'}
          {#if selected.transport === 'agy_acp'}Cockpit connects to Gemini through <code>agy acp</code>.{/if}
          Run <code>agy login</code> in a terminal on {host} to sign in.
        {:else if selected.transport === 'chatgpt_plan'}
          Sign in with your browser on {host}.
        {:else if selected.transport === 'codex_guarded'}
          Run <code>codex login</code> on {host} and sign in with ChatGPT.
          Guarded Codex is enabled in the daemon configuration on Unix.
        {:else if selected.transport === 'codex_cli'}
          Run <code>codex login</code> on {host}. Sign in with ChatGPT to see Codex limits and reset times in Usage.
        {:else if selected.transport === 'claude_cli'}
          Run <code>claude auth login</code> on {host} and finish in your browser.
        {:else if selected.transport === 'opencode_cli'}
          Run <code>opencode auth login</code> on {host}. Choose your provider and a matching model.
        {:else if selected.id === 'ollama'}
          Start Ollama on {host}. Run <code>ollama list</code> to check installed models.
          If the list is empty, download a model with <code>ollama pull &lt;model&gt;</code>.
        {:else}
          Enter the name of an environment variable or an absolute key file path on {host}. The file takes priority. Never paste the key itself.
        {/if}
        {#if status(selected) === 'STALE'} Showing cached provider information. Check again to verify availability.{/if}
        {#if status(selected) === 'UNVERIFIED'} Cockpit could not confirm login. You can try a model manually.{/if}
        {#if cockpit.canInstallCli(selected)} The installer opens in PowerShell on this computer.{/if}
      </p>
      {#if selected.enabled && selected.transport === 'openai_compat' && selected.id !== 'ollama'}
        <div class="mt-3 grid gap-2 text-xs">
          <label>API key environment variable
            <input class="mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2"
              disabled={checking} bind:value={keyEnv} />
          </label>
          <label>API key file on {host}
            <input class="mt-1 w-full rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2"
              disabled={checking} bind:value={keyFile} />
          </label>
          <button class="justify-self-start font-medium text-[var(--accent-blue)]"
            disabled={checking || (!keyFile.trim() && !keyEnv.trim())}
            onclick={() => selected && refresh(selected, 'key')}>Save and check</button>
        </div>
      {/if}
      {#if error}<p role="alert" class="mt-2 text-xs">{error}</p>{/if}
      {#if !selected.enabled}
        <button disabled={checking} class="mt-2 font-medium" onclick={() => selected && refresh(selected, 'enable')}>Enable provider</button>
      {:else if selected.transport === 'chatgpt_plan'}
        {@const profile = selected}
        <ChatGptAccount provider={profile} onchange={() => {
          if (providerId === profile.id) choose(profile);
        }} />
      {:else if selected.id === 'gemini' && selected.transport === 'agy_cli'}
        <button disabled={checking} class="mt-2 font-medium" onclick={() => selected && refresh(selected, 'acp')}>Switch to ACP</button>
      {:else if cockpit.canLoginCli(selected) && selected.health.authenticated !== true}
        <button disabled={checking} class="mt-2 font-medium" onclick={() => selected && refresh(selected, 'login')}>Sign in with CLI</button>
      {:else if cockpit.canInstallCli(selected) && !checking}
        <button class="mt-2 font-medium" disabled={!!cockpit.installingProviderId} onclick={() => selected && refresh(selected, 'install')}>Install CLI</button>
      {/if}
      {/if}
    </div>
    {#if ready && selected.models.length}
      <label for="setup-model" class="font-medium">Model</label>
      <select id="setup-model" bind:value={modelId} disabled={checking || saving}
        class="mt-2 w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2">
        {#each selected.models as m}
          <option value={m.model_id}>{m.display_name || m.model_id}</option>
        {/each}
      </select>
      <p class="mt-2 text-xs text-[var(--text-muted)]">Add another model or provider, then choose your starting model.</p>
    {:else}
      {#if ready}<p class="mb-2">No models available. Check again or configure this provider.</p>{/if}
      <button class="text-[var(--accent-blue)]" onclick={() => finish('providers')}>Configure providers</button>
    {/if}
    <div class="mt-5 flex items-center justify-between">
      <button disabled={checking || saving} onclick={() => choose()}>Back</button>
      <button class="rounded-lg bg-[var(--btn-primary-bg)] px-4 py-2 font-semibold text-[var(--btn-primary-text)] disabled:opacity-40"
        disabled={!ready || checking || saving || !cockpit.activeSession.id || !selected.models.some(m => m.model_id === modelId)}
        onclick={addModel}>Add model</button>
    </div>
  {/if}
  {/if}
</dialog>
