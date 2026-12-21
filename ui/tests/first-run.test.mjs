import test from 'node:test';
import assert from 'node:assert/strict';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const empty = { providers: [], sessions: [], workspaces: [], quotas: [], usage_events: [] };

test('first launch has no demo data and can create a chat without a provider', async (t) => {
  for (const rows of [cockpit.providers, cockpit.sessions, cockpit.workspaces, cockpit.quotas, cockpit.usageEvents]) {
    assert.deepEqual(rows, []);
  }
  assert.equal(cockpit.activeProvider.enabled, false);
  assert.equal(cockpit.activeModel.model_id, '');
  assert.deepEqual(await transport.checkProviderQuotas(), []);
  t.mock.method(transport, 'createSession', async args => {
    assert.equal(args.active_provider, null);
    assert.equal(args.active_model, null);
    return { ...args, id: 'chat', messages: [], bindings: [], status: 'idle' };
  });
  await cockpit.hydrateFromBootstrap(empty, false);
  assert.equal(cockpit.activeSession.id, 'chat');
  assert.equal(cockpit.activeSession.active_provider, '');
  assert.equal(cockpit.activeSession.active_model, '');
});

test('bootstrap uses available models and drops stale catalogs and quota data on refresh', async (t) => {
  const provider = {
    id: 'gemini', transport: 'agy_acp', enabled: true, health: { reachable: true, authenticated: true },
    models: [{ provider_id: 'gemini', model_id: 'live', display_name: 'Live' }]
  };
  t.mock.method(transport, 'createSession', async args => ({
    ...args, id: 'live-chat', messages: [], bindings: [], status: 'idle'
  }));
  await cockpit.hydrateFromBootstrap({
    ...empty, providers: [{ ...provider, id: 'offline', health: { reachable: false } }, provider],
    quotas: [{ provider_id: 'gemini' }]
  }, false);
  assert.equal(cockpit.activeSession.active_provider, 'gemini');
  assert.equal(cockpit.activeModel.model_id, 'live');
  await cockpit.hydrateFromBootstrap({
    ...empty, providers: [{ ...provider, models: [] }], sessions: cockpit.sessions
  }, true);
  assert.deepEqual(cockpit.providers.map(p => p.id), ['gemini']);
  assert.deepEqual(cockpit.activeProvider.models, []);
  assert.deepEqual(cockpit.quotas, []);
  assert.equal(cockpit.activeSession.active_model, 'live');
});

test('a stale Neon selection, unknown login or a disconnected daemon cannot show READY', async () => {
  const p = { id: 'gemini', enabled: true, transport: 'agy_acp',
    models: [{ model_id: 'neon', provider_id: 'gemini' }], health: { reachable: true } };
  await cockpit.hydrateFromBootstrap({ ...empty, providers: [p], sessions: [
    { id: 'saved', active_provider: 'gemini', active_model: 'neon', messages: [], bindings: [] }
  ] }, false);
  assert.equal(cockpit.healthyProviderCount, 0);
  assert.equal(cockpit.activeModelReady, false);
  const provider = cockpit.activeProvider;
  provider.health.authenticated = false;
  assert.equal(cockpit.providerStatus(provider), 'SIGN IN');
  provider.health.authenticated = true;
  assert.equal(cockpit.activeModelReady, true);
  cockpit.daemonStatus = 'disconnected';
  assert.equal(cockpit.healthyProviderCount, 0);
  cockpit.daemonStatus = 'connected';
  provider.models = [];
  assert.equal(cockpit.activeModelReady, false);
  assert.equal(cockpit.healthyProviderCount, 0);
});

test('a failed recheck clears prior readiness without deleting the chat selection', async t => {
  const provider = cockpit.activeProvider;
  provider.models = [{ model_id: 'neon', provider_id: 'gemini' }];
  assert.equal(cockpit.activeModelReady, true);
  t.mock.method(transport, 'checkProviderHealth', async () => { throw new Error('unreachable'); });
  await assert.rejects(cockpit.checkProviderHealth('gemini'), /unreachable/);
  assert.equal(cockpit.healthyProviderCount, 0);
  assert.equal(cockpit.activeSession.active_model, 'neon');
});

test('direct ChatGPT login refreshes its catalog and keeps Codex limits separate', async t => {
  const { render } = await server.ssrLoadModule('svelte/server');
  const { default: Account } = await server.ssrLoadModule('/src/lib/components/ChatGptAccount.svelte');
  const { default: Usage } = await server.ssrLoadModule('/src/lib/components/UsagePopover.svelte');
  const profile = { enabled: true, models: [], health: { reachable: true, authenticated: false } };
  await cockpit.hydrateFromBootstrap({
    ...empty, sessions: [cockpit.activeSession],
    providers: [
      { ...profile, id: 'chatgpt', transport: 'chatgpt_plan', capabilities: { supports_attachments: false } },
      { ...profile, id: 'codex', transport: 'codex_cli' }
    ],
    quotas: [{ provider_id: 'chatgpt' }, { provider_id: 'codex' }]
  }, true);
  assert.deepEqual(cockpit.liveProviderIds, ['chatgpt', 'codex']);
  assert.deepEqual(cockpit.quotas.map(q => q.provider_id), ['chatgpt', 'codex']);
  const p = cockpit.getProvider('chatgpt');
  assert.equal(cockpit.providerStatus(p), 'SIGN IN');
  const calls = [];
  const desktop = cockpit.isDesktop;
  const mode = cockpit.daemonMode;
  t.after(() => {
    delete globalThis.window;
    cockpit.isDesktop = desktop;
    cockpit.daemonMode = mode;
  });
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args.action]) } };
  t.mock.method(globalThis, 'setTimeout', () => 0);
  t.mock.method(transport, 'checkProviderHealth', async () => ({
    reachable: true, authenticated: calls.at(-1)[1] === 'login'
  }));
  const models = t.mock.method(transport, 'refreshProviderModels', async () => [
    { model_id: 'live', provider_id: 'chatgpt', supports_attachments: true }
  ]);
  cockpit.isDesktop = true;
  cockpit.daemonMode = 'remote';
  const account = () => render(Account, { props: { provider: p } }).body;
  assert.doesNotMatch(account(), /Continue with ChatGPT/);
  await cockpit.chatGptAccount('login');
  assert.deepEqual(calls, []);
  cockpit.daemonMode = 'local_attached';
  assert.match(account(), /Continue with ChatGPT/);
  await Promise.all([cockpit.chatGptAccount('login'), cockpit.chatGptAccount('login')]);
  assert.equal(cockpit.providerStatus(p), 'READY');
  assert.match(account(), /Sign out/);
  assert.equal(p.models[0].supports_attachments, false);
  await cockpit.chatGptAccount('usage');
  t.mock.method(transport, 'checkProviderQuotas', async () => [
    { provider_id: 'chatgpt', windows: [] },
    { provider_id: 'codex', windows: [{ label: 'Weekly', used_percent: 37, resets_at: '1780000000' }] }
  ]);
  await cockpit.refreshQuotas();
  assert.deepEqual(cockpit.getProviderUsageSummary('chatgpt').quota.windows, []);
  assert.equal(cockpit.getProviderUsageSummary('codex').quota.windows[0].used_percent, 37);
  const codex = cockpit.getProvider('codex');
  assert.equal(cockpit.limitSummaries().length, 2);
  codex.health.authenticated = true;
  cockpit.usageEvents = ['codex', 'chatgpt'].map(provider_id => ({
    provider_id, input_tokens: 10, output_tokens: 2, created_at: new Date().toISOString()
  }));
  const limits = cockpit.limitSummaries();
  assert.deepEqual(limits.map(row => row.provider.id), ['codex']);
  assert.equal(limits[0].summary.totalTokens, 24);
  assert.equal(limits[0].summary.turns, 2);
  assert.equal(cockpit.getProviderUsageSummary('codex').totalTokens, 12);
  assert.equal(cockpit.getProviderUsageSummary('chatgpt').totalTokens, 12);
  const html = render(Usage).body;
  assert.match(html, />\s*Codex\s*</);
  assert.doesNotMatch(html, /Codex \+|>\s*ChatGPT\s*</);
  assert.doesNotMatch(html, /View plan and app limits/);
  assert.match(html, /Manage usage/);
  assert.match(html, /Weekly/);
  assert.match(html, /Resets/);
  assert.equal(html.match(/37% used/g)?.length, 1);
  codex.enabled = false;
  assert.deepEqual(cockpit.limitSummaries().map(row => row.provider.id), ['chatgpt']);
  assert.match(render(Usage).body, /Manage usage/);
  codex.enabled = true;
  await cockpit.chatGptAccount('logout');
  assert.equal(cockpit.limitSummaries().length, 2);
  assert.equal(cockpit.providerStatus(p), 'SIGN IN');
  assert.deepEqual(p.models, []);
  assert.equal(models.mock.callCount(), 1);
  assert.deepEqual(calls, ['login', 'usage', 'logout'].map(action => ['chatgpt_account', action]));
});

test('the Antigravity pause warns once and blocks both transports while Codex stays ready', async t => {
  const warning = "Antigravity is issuing 429's, please switch to a different provider or take a break.";
  const profiles = ['agy_acp', 'agy_cli', 'codex_cli'].map(transport => ({
    id: transport, transport, enabled: true, health: { reachable: true, authenticated: true },
    models: [{ provider_id: transport, model_id: 'model' }]
  }));
  await cockpit.hydrateFromBootstrap({ ...empty, providers: profiles, sessions: [
    { id: 'chat', active_provider: 'agy_acp', active_model: 'model', messages: [], bindings: [] }
  ] }, false);
  t.mock.method(globalThis, 'setTimeout', () => 0);
  cockpit.pauseAntigravity();
  assert.equal(await cockpit.selectModel('agy_cli', 'model'), false);
  assert.equal(cockpit.providerStatus(cockpit.activeProvider), 'PAUSED');
  assert.equal(cockpit.providerStatus(cockpit.getProvider('agy_cli')), 'PAUSED');
  assert.equal(cockpit.providerStatus(cockpit.getProvider('codex_cli')), 'READY');
  assert.equal(cockpit.toasts.filter(t => t.message === warning && t.tone === 'warning').length, 1);
});

test('new providers join the live registry on save and leave it on removal', async t => {
  t.mock.method(transport, 'updateProviderConfig', async () => {});
  t.mock.method(transport, 'removeProvider', async () => {});
  t.mock.method(cockpit, 'pushToast', () => {});
  t.mock.method(cockpit, 'refreshQuotas', async () => {});
  t.mock.method(cockpit, 'checkProviderHealth', async () => {});
  const id = 'custom-api';
  assert.equal(await cockpit.addProvider({ id, name: 'Custom', transport: 'openai_compat',
    billing_mode: 'payg', model_catalog: ['one'] }), true);
  const provider = cockpit.getProvider(id);
  Object.assign(provider.health, { reachable: true, authenticated: null });
  assert.equal(cockpit.providerStatus(provider), 'UNVERIFIED');
  provider.health.authenticated = true;
  assert.equal(cockpit.providerStatus(provider), 'READY');
  await cockpit.removeProvider(id);
  assert.equal(cockpit.liveProviderIds.includes(id), false);
  assert.equal(cockpit.providerStatus(provider), 'OFFLINE');
});

test('cached provider health or models keep a manual selection without advertising readiness', async t => {
  const provider = {
    id: 'codex', transport: 'codex_cli', enabled: true, health: { reachable: true, authenticated: true },
    models: [{ provider_id: 'codex', model_id: 'selected', display_name: 'Selected' }]
  };
  const session = { id: 'chat', active_provider: 'codex', active_model: 'selected', messages: [], bindings: [] };
  t.mock.method(transport, 'providerSnapshot', async () => { throw new Error('timeout'); });
  for (const flags of [{ health_stale: true }, { models_stale: true }]) {
    await cockpit.hydrateFromBootstrap({ ...empty, providers: [{ ...provider, ...flags }], sessions: [session] }, false);
    await cockpit.refreshProviderSnapshot(cockpit.snapshotEpoch, false);
    assert.equal(cockpit.providerStatus(cockpit.activeProvider), 'STALE');
    assert.equal(cockpit.canTryActiveModel, true);
    assert.equal(cockpit.activeModelReady, false);
    assert.equal(cockpit.healthyProviderCount, 0);
    assert.equal(cockpit.preferredProvider(), undefined);
    cockpit.activeProvider.health.authenticated = false;
    assert.equal(cockpit.providerStatus(cockpit.activeProvider), 'SIGN IN');
    assert.equal(cockpit.canTryActiveModel, false);
  }
  cockpit.hydrateProviders([provider]);
  assert.equal(cockpit.providerStatus(cockpit.activeProvider), 'READY');
  assert.equal(cockpit.activeModelReady, true);
  assert.equal(cockpit.healthyProviderCount, 1);
});
