import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type {
  AttachmentItem,
  BackendHealth,
  Mode,
  ProviderProfile,
  ProviderQuota,
  ReasoningEffort,
  TurnEvent
} from '$lib/types/cockpit';
import { INITIAL_QUOTAS } from '$lib/data/seed';

export interface SendTurnParams {
  sessionId: string;
  providerId: string;
  transportKind: string;
  modelId: string;
  modelName: string;
  mode: Mode;
  reasoningEffort: ReasoningEffort;
  userText: string;
  attachments: AttachmentItem[];
  workspaceName?: string;
  existingProviderSessionId?: string | null;
  preferNativeMockIpc?: boolean;
}

export interface StreamController {
  cancel: () => void;
}

/**
 * Single seam between the Svelte 5 UI and the Rust Tauri backend.
 * Phase 0 supports the live Tauri `stream_mock_turn` IPC command on `cockpit://turn-event`,
 * while also providing a rich local TurnEvent stream for full UI interaction until Phase 1+
 * adapters (`send_turn`, `cancel_turn`, `health_check`, `list_models`) land in `src-tauri`.
 */
export class CockpitTransport {
  readonly isDesktop: boolean;

  constructor() {
    this.isDesktop = typeof window !== 'undefined' && isTauri();
  }

  /**
   * Exercises the real Phase 0 Rust Tauri command `stream_mock_turn` over `cockpit://turn-event`.
   */
  streamDesktopMockTurn(onEvent: (event: TurnEvent) => void): StreamController {
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    if (!this.isDesktop) {
      return this.simulateMockTurn(onEvent);
    }

    const start = async () => {
      try {
        unlisten = await listen<TurnEvent>('cockpit://turn-event', ({ payload }) => {
          if (cancelled) return;
          onEvent(payload);
          if (payload.type === 'turn_complete' || payload.type === 'turn_error') {
            unlisten?.();
            unlisten = undefined;
          }
        });
        if (cancelled) {
          unlisten?.();
          return;
        }
        await invoke('stream_mock_turn');
      } catch (error: unknown) {
        unlisten?.();
        if (!cancelled) {
          onEvent({
            type: 'turn_error',
            code: 'ipc_error',
            message: `Tauri IPC call failed: ${String(error)}`,
            retryable: true
          });
        }
      }
    };

    void start();

    return {
      cancel: () => {
        cancelled = true;
        unlisten?.();
        unlisten = undefined;
        onEvent({ type: 'turn_complete', stop_reason: 'cancelled' });
      }
    };
  }

  /**
   * Streams a turn using the exact `TurnEvent` vocabulary.
   * In Phase 1+, this method swaps directly to `invoke('send_turn', ...)` + `listen('cockpit://turn-event')`.
   */
  sendTurn(params: SendTurnParams, onEvent: (event: TurnEvent) => void): StreamController {
    if (params.preferNativeMockIpc && this.isDesktop) {
      return this.streamDesktopMockTurn(onEvent);
    }

    let cancelled = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    const schedule = (ms: number, fn: () => void) => {
      const id = setTimeout(() => {
        if (!cancelled) fn();
      }, ms);
      timers.push(id);
    };

    const wantsSubagent =
      params.mode === 'work' &&
      /\b(subagent|delegate|critique|review|deepseek|glm|kimi|audit)\b/i.test(params.userText);

    const providerSessionId =
      params.existingProviderSessionId ??
      `${params.providerId.slice(0, 3)}_${Math.random().toString(36).slice(2, 10)}`;

    let t = 90;

    if (!params.existingProviderSessionId) {
      schedule(t, () => {
        onEvent({ type: 'session_bound', provider_session_id: providerSessionId });
      });
      t += 100;
    }

    // Stream reasoning for reasoning-capable setups
    const reasoningChunks =
      params.mode === 'work'
        ? [
            `Checking ${params.workspaceName ?? 'workspace'} Tier 2 context delta and warm binding (${providerSessionId})…\n`,
            wantsSubagent
              ? 'Dispatching a read-only critique subagent via Cockpit loopback MCP broker before synthesizing the final response.\n'
              : `No memory drift detected. Keeping prefix intact for ${params.modelName} prompt cache hit.`
          ]
        : [
            `Chat mode active — zero workspace files or .cockpit memory attached.\n`,
            `Responding directly with ${params.modelName} (${params.reasoningEffort} effort).`
          ];

    for (const chunk of reasoningChunks) {
      schedule(t, () => onEvent({ type: 'reasoning_delta', text: chunk }));
      t += 220;
    }

    if (wantsSubagent) {
      const callId = `sub_${Date.now().toString(36)}`;
      schedule(t, () => {
        onEvent({
          type: 'tool_call_start',
          call_id: callId,
          name: 'delegate_subagent',
          is_subagent: true,
          args_json: {
            provider: 'opencode',
            model: 'fireworks-ai/accounts/fireworks/models/deepseek-v4p1-flash',
            mode: 'readonly',
            include_memory: true,
            task: `Critique and verify approach for: ${params.userText.slice(0, 140)}`
          }
        });
      });
      t += 950;
      schedule(t, () => {
        onEvent({
          type: 'tool_call_result',
          call_id: callId,
          is_error: false,
          duration_ms: 940,
          output: `### Subagent Critique (DeepSeek V4.1 Flash)\n\n- **Prefix cache safety:** Verified append-only delta structure.\n- **UI contract:** Keep \`TurnEvent\` updates immutable per message row so mid-thread provider switches stay auditable.\n- **Recommendation:** Ready to wire into Phase 1 \`cockpit-core\` adapters.`
        });
      });
      t += 180;
    } else if (params.mode === 'work' && params.attachments.length > 0) {
      const callId = `tool_${Date.now().toString(36)}`;
      schedule(t, () => {
        onEvent({
          type: 'tool_call_start',
          call_id: callId,
          name: 'read_file',
          is_subagent: false,
          args_json: { path: params.attachments[0].path }
        });
      });
      t += 320;
      schedule(t, () => {
        onEvent({
          type: 'tool_call_result',
          call_id: callId,
          is_error: false,
          duration_ms: 310,
          output: `Loaded ${params.attachments[0].path} into turn context.`
        });
      });
      t += 140;
    }

    const attachmentNote =
      params.attachments.length > 0
        ? `\n\nAttached context: ${params.attachments.map((a) => `\`${a.name}\``).join(', ')}.`
        : '';

    const responseText =
      params.mode === 'work'
        ? `Received in **Work mode** on **${params.workspaceName ?? 'workspace'}** via \`${params.providerId} / ${params.modelName}\` (\`${params.transportKind}\`).${attachmentNote}

${
  wantsSubagent
    ? `I delegated a read-only pass to **DeepSeek V4.1 Flash** and folded its notes inline (click the subagent card above to open the full inspector).\n\n`
    : ''
}### Next steps ready for Phase 1 wiring
- **Binding:** \`${providerSessionId}\` (${params.existingProviderSessionId ? 'warm resume — prefix cache preserved' : 'fresh binding seeded from Tier 1 memory'})
- **Prompt captured:** "${params.userText.trim().slice(0, 140)}${params.userText.trim().length > 140 ? '…' : ''}"

\`\`\`ts
// Phase 1 swap inside ui/src/lib/transport/client.ts
await invoke('send_turn', {
  sessionId: '${params.sessionId}',
  providerId: '${params.providerId}',
  modelId: '${params.modelId}',
  mode: '${params.mode}'
});
\`\`\`

> *Phase 0 preview stream:* Real CLI/HTTP backend adapters land in Phase 1. Use **Check Desktop IPC** in an empty thread anytime to verify live Rust → WebView2 events.`
        : `Answering in **Chat mode** via **${params.modelName}** (bare model, no workspace files or \`.cockpit/\` memory loaded).${attachmentNote}

You asked:
> ${params.userText.trim().slice(0, 220)}${params.userText.trim().length > 220 ? '…' : ''}

Phase 0 currently runs the UI against Cockpit's typed \`TurnEvent\` stream without invoking external CLIs yet. Once Phase 1 connects \`AgyCliAdapter\` and \`CodexCliAdapter\`, this composer streams live tokens directly from your local CLIs over \`cockpit://turn-event\`.`;

    // Stream word-by-word chunks smoothly
    const tokens = responseText.match(/\S+\s*/g) ?? [responseText];
    const chunkSize = 3;
    for (let i = 0; i < tokens.length; i += chunkSize) {
      const piece = tokens.slice(i, i + chunkSize).join('');
      schedule(t, () => onEvent({ type: 'text_delta', text: piece }));
      t += 28;
    }

    const inputTokens = Math.max(180, Math.round(params.userText.length * 1.4) + (params.mode === 'work' ? 1420 : 120));
    const outputTokens = Math.max(60, Math.round(responseText.length / 4));
    const cacheRead =
      params.providerId === 'ollama'
        ? null
        : params.existingProviderSessionId
          ? Math.round(inputTokens * 0.82)
          : Math.round(inputTokens * 0.35);

    schedule(t + 60, () => {
      onEvent({
        type: 'usage_report',
        input: inputTokens,
        output: outputTokens,
        cache_read: cacheRead,
        cache_write: params.existingProviderSessionId ? null : 240,
        reasoning: params.providerId === 'ollama' ? null : 190
      });
    });

    schedule(t + 120, () => {
      onEvent({ type: 'turn_complete', stop_reason: 'end_turn' });
    });

    return {
      cancel: () => {
        cancelled = true;
        for (const id of timers) clearTimeout(id);
        onEvent({ type: 'turn_complete', stop_reason: 'cancelled' });
      }
    };
  }

  private simulateMockTurn(onEvent: (event: TurnEvent) => void): StreamController {
    let cancelled = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    const chunks = [
      'Hello',
      ' from',
      ' Cockpit.',
      ' This',
      ' text',
      ' arrived',
      ' over',
      ' the',
      ' event',
      ' channel.'
    ];
    chunks.forEach((text, index) => {
      timers.push(
        setTimeout(() => {
          if (!cancelled) onEvent({ type: 'text_delta', text });
        }, (index + 1) * 90)
      );
    });
    timers.push(
      setTimeout(() => {
        if (!cancelled) onEvent({ type: 'turn_complete', stop_reason: 'mock_complete' });
      }, (chunks.length + 1) * 90)
    );
    return {
      cancel: () => {
        cancelled = true;
        for (const id of timers) clearTimeout(id);
      }
    };
  }

  async checkProviderQuotas(): Promise<ProviderQuota[]> {
    if (this.isDesktop) {
      try {
        return await invoke<ProviderQuota[]>('check_provider_quotas');
      } catch {
        // Fall through to unavailable snapshot if IPC fails
      }
    }
    const checked_at = new Date().toISOString();
    return INITIAL_QUOTAS.map((q) => ({ ...q, checked_at }));
  }

  async checkProviderHealth(provider: ProviderProfile): Promise<BackendHealth> {
    await new Promise((r) => setTimeout(r, 420));
    const checked_at = new Date().toISOString();
    if (provider.id === 'ollama') {
      return {
        reachable: false,
        authenticated: provider.api_key_env ? true : null,
        version: null,
        message: `Local ${provider.base_url ?? 'http://localhost:11434/v1'} unreachable · keyed endpoint ready when ${provider.api_key_env ?? 'API key'} is set`,
        checked_at
      };
    }
    return {
      ...provider.health,
      reachable: true,
      authenticated: true,
      checked_at
    };
  }
}

export const transport = new CockpitTransport();
