<script lang="ts">
  import { cockpit } from '$lib/stores/cockpit.svelte';
  import { transport } from '$lib/transport/client';
  import type { Message, WorkflowStepRun } from '$lib/types/cockpit';
  import { formatUsd, formatDuration } from '$lib/utils/format';
  import { elapsed, stepUsage, totals, type TimelineRow } from './runTimeline';
  import Icon from '../Icon.svelte';

  let { row, step, message, now, end }: {
    row: TimelineRow;
    step?: WorkflowStepRun;
    message?: Message;
    now: number;
    end: string | null;
  } = $props();

  let def = $derived(row.definition);
  let info = $derived(step && stepUsage(step, message));
  let usage = $derived(info?.usage);
  let spend = $derived(step && totals([step], new Map(message ? [[message.id, message]] : []), cockpit.providers).cost);
  let provider = $derived(info?.provider ?? (def?.kind === 'skill' ? def.provider : null));
  let model = $derived(info?.model ?? (def?.kind === 'skill' ? def.model : null));
  let output = $derived(step?.status === 'running'
    ? message?.content_md || step?.assistant_output_md
    : step?.assistant_output_md || message?.content_md);
  let artifacts = $derived.by(() => {
    if (!step?.artifact_dir || step.is_escalation || (def?.kind !== 'skill' && def?.kind !== 'script')) return [];
    const files = new Set(def.required_artifacts ?? []);
    if (def.output?.file) files.add(def.output.file);
    if (def.kind === 'script' && def.capture_stdout_as) files.add(def.capture_stdout_as);
    return [...files];
  });
  let preview = $state('');
  let content = $state('');
  let loading = $state(false);

  $effect(() => {
    if (!preview || !step) return;
    const controller = new AbortController();
    loading = true;
    void transport.readStepArtifact(step, preview, controller.signal)
      .then((text) => { if (!controller.signal.aborted) content = text || 'Empty file.'; })
      .catch((error) => { if (!controller.signal.aborted) content = String(error); })
      .finally(() => { if (!controller.signal.aborted) loading = false; });
    return () => controller.abort();
  });

  function prettyJson(value: string) {
    try { return JSON.stringify(JSON.parse(value), null, 2); } catch { return value; }
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      cockpit.pushToast('Output copied.', 'success');
    } catch {
      cockpit.pushToast('Could not copy. Select the text to copy manually.', 'warning');
    }
  }
</script>

{#snippet log(title: string, text: string)}
  <div class="border-t border-[var(--line)]">
    <div class="flex items-center justify-between bg-[var(--bg-code-header)] px-3.5 py-1">
      <span class="run-caption">{title}</span>
      <button class="p-1.5 text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
        title="Copy {title}" aria-label="Copy {title}" onclick={() => copy(text)}><Icon name="copy" size={13} /></button>
    </div>
    <pre class="run-log">{text}</pre>
  </div>
{/snippet}

<div class="space-y-2.5 px-3.5 py-3">
  <h3 class="nasa-title text-[16px] leading-snug">{step?.step_title ?? row.title}</h3>
  {#if step}
    <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11.5px] text-[var(--text-secondary)]">
      <span class="run-status" data-state={step.status}>{step.status.replaceAll('_', ' ')}</span>
      <span class="mc-mono">{elapsed(step.started_at, step.ended_at ?? end, now)}</span>
      <time datetime={step.started_at} title={new Date(step.started_at).toLocaleString()}>{new Date(step.started_at).toLocaleTimeString()}</time>
      {#if step.check_exit_code != null}<span class="mc-mono">Exit {step.check_exit_code}</span>{/if}
    </div>
    {#if row.state === 'pending'}
      <p class="text-xs text-[var(--accent-amber-badge)]">Showing a previous attempt. This step is pending again.</p>
    {/if}
  {:else}
    <p class="text-xs text-[var(--text-secondary)]">{row.state === 'running' ? 'Starting…' : 'This step has not run.'}</p>
  {/if}
  {#if provider || model}
    <p class="mc-mono text-[11.5px] text-[var(--text-secondary)]">{[provider, model].filter(Boolean).join(' · ')}</p>
  {/if}
  {#if step?.step_kind === 'skill'}
    {#if usage}
      <div class="flex flex-wrap gap-x-3 gap-y-1 text-[11.5px] text-[var(--text-secondary)]">
        <span>{usage.input_tokens?.toLocaleString() ?? '—'} in</span>
        <span>{usage.output_tokens?.toLocaleString() ?? '—'} out</span>
        {#if usage.cache_read_tokens}<span>{usage.cache_read_tokens.toLocaleString()} cached</span>{/if}
        {#if usage.reasoning_tokens}<span>{usage.reasoning_tokens.toLocaleString()} reasoning</span>{/if}
        {#if usage.usage_source === 'estimated'}<span>Estimated tokens</span>{/if}
        {#if spend != null}<span>Est. {formatUsd(spend)}</span>{/if}
      </div>
    {:else if step.status !== 'running'}
      <p class="text-xs text-[var(--text-muted)]">No usage reported.</p>
    {/if}
  {/if}
  {#if step?.decision}
    <p class="text-[13px] capitalize">{step.is_escalation && step.decision === 'approved' ? 'Failure overridden' : step.decision === 'revise' ? 'Revision requested' : step.decision}</p>
  {/if}
  {#if step?.decision_note}<p class="whitespace-pre-wrap text-[13px]">{step.decision_note}</p>{/if}
</div>

{#if step?.check_command}
  <div class="flex items-start gap-2 border-t border-[var(--line)] bg-[var(--bg-input)] px-3.5 py-2.5 text-[var(--text-secondary)]">
    <Icon name="terminal" size={14} class="mt-0.5" />
    <code class="whitespace-pre-wrap text-xs">{step.check_command}</code>
  </div>
{/if}
{#if step?.check_output}{@render log(step.step_kind === 'skill' ? 'Diagnostics' : 'Command output', step.check_output)}{/if}
{#if output}{@render log(step?.status === 'running' ? 'Live output' : 'Model output', output)}{/if}
{#if step && !step.check_output && !output && !step.decision && step.status !== 'skipped'}
  <p class="border-t border-[var(--line)] p-3.5 text-xs text-[var(--text-muted)]">
    {step.status === 'running' ? 'Waiting for output…' : 'No output recorded for this attempt.'}
  </p>
{/if}

{#each message?.warnings ?? [] as warning}
  {#if warning.message !== step?.check_output}
    <p class="p-3 text-xs text-[var(--accent-amber-badge)]">{warning.message}</p>
  {/if}
{/each}
{#if message?.tool_invocations.length}
  <h4 class="run-rule run-caption">Tool log · {message.tool_invocations.length}</h4>
  {#each message.tool_invocations as tool (tool.id)}
    <details>
      <summary>{tool.tool_name} · {tool.status} {formatDuration(tool.duration_ms)}</summary>
      {#if tool.result_text || tool.streaming_output}
        <pre class="run-log">{tool.result_text || tool.streaming_output}</pre>
      {:else}
        <p class="px-3 pb-3 text-xs text-[var(--text-muted)]">No output recorded.</p>
      {/if}
    </details>
  {/each}
{/if}
{#if step?.gate_answer_json}
  <details><summary>Decision record</summary><pre class="run-log">{prettyJson(step.gate_answer_json)}</pre></details>
{/if}
{#if artifacts.length}
  <div class="border-t border-[var(--line)]">
    <div class="space-y-2 px-3.5 py-3">
      <h4 class="run-caption">Output files</h4>
      <div class="flex flex-wrap gap-2">
        {#each artifacts as file}
          <button class="run-control" aria-pressed={preview === file} onclick={() => (preview = preview === file ? '' : file)}>
            <Icon name="file-code" size={13} />{file}
          </button>
        {/each}
      </div>
    </div>
    {#if preview}<pre class="run-log">{loading ? 'Loading file…' : content}</pre>{/if}
  </div>
{/if}
{#if def}
  <details><summary>Step definition</summary><pre class="run-log">{JSON.stringify(def, null, 2)}</pre></details>
{/if}

<style>
  details { border-top: 1px solid var(--line); }
  summary { padding: 11px 14px; font-size: 12px; color: var(--text-secondary); }
  summary:hover { color: var(--text-primary); background: var(--bg-hover); }
  button[aria-pressed='true'] { border-color: var(--border-focus); }
</style>
