import test from 'node:test';
import assert from 'node:assert/strict';
import { cockpit, transport } from './workflow-test-env.mjs';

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
