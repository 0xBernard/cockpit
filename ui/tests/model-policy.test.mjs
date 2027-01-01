import test from 'node:test';
import assert from 'node:assert/strict';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const { CockpitTransport } = await server.ssrLoadModule('/src/lib/transport/client.ts');
const { defaults, preset, readPreset, stackRequest } = await server.ssrLoadModule('/src/lib/components/workflows/localRuns.ts');
const old = { provider_id: 'claude-work', model_id: 'claude-opus-5-5' };
const route = { provider_id: 'opencode', model_id: 'opencode-go/claude-haiku-5-5' };
const model = (id, display_name = id) => ({ provider_id: 'opencode', model_id: id, display_name });
const provider = {
  id: 'opencode', enabled: true, transport: 'openai_compat',
  health: { reachable: true, authenticated: true },
  models: [model(route.model_id), model('opaque', 'Anthropic Sonnet 5'), model('default')],
  model_catalog: ['OPAQUE', 'claude-sonnet-5-5', 'vendor/fable-5', 'openai/gpt-6.3-astra']
};
const session = {
  id: 'history', active_provider: old.provider_id, active_model: old.model_id,
  messages: [{ ...old, role: 'assistant', content_md: 'Archived answer', tool_invocations: [] }],
  bindings: [{ ...old, transport_kind: 'claude_cli', invalidated_at: null }]
};
const data = {
  providers: [provider, { ...provider, id: 'alias', binary: 'C:\\bin\\claude.exe' },
    { ...provider, id: 'claude', enabled: false }, { ...provider, id: 'custom', transport: 'claude_cli' }],
  sessions: [session], workspaces: [], quotas: [old], usage_events: [old]
};

test('legacy catalogs, probes and reconnects filter IDs and labels without rewriting history', async t => {
  t.mock.method(cockpit, 'pushToast', () => {});
  await cockpit.hydrateFromBootstrap({ ...data, modelPolicy: false }, false);
  assert.match(cockpit.policyProblem, /Update the worker/);
  assert.deepEqual(cockpit.liveProviderIds, ['opencode']);
  assert.deepEqual(cockpit.activeSession.bindings, []);
  assert.equal(cockpit.activeSession.active_model, '');
  assert.equal(cockpit.activeSession.messages[0].provider_id, old.provider_id);
  assert.equal(cockpit.usageEvents[0].model_id, old.model_id);
  assert.deepEqual(cockpit.quotas, []);
  assert.deepEqual(cockpit.providers[0].model_catalog, ['openai/gpt-6.3-astra']);
  assert.deepEqual(cockpit.providers[0].models.map(m => m.model_id), ['openai/gpt-6.3-astra']);
  await cockpit.hydrateFromBootstrap({ ...data, modelPolicy: true }, true);
  assert.equal(cockpit.policyProblem, '');
  t.mock.method(transport, 'checkProviderHealth', async () => provider.health);
  t.mock.method(transport, 'refreshProviderModels', async () => [
    model('opaque'), model('v2', 'Opus 4'), model('vendor/sonnet4-high'), model('octopus')
  ]);
  await cockpit.checkProviderHealth(provider.id);
  assert.deepEqual(cockpit.providers[0].models.map(m => m.model_id), ['octopus']);
  cockpit.hydrateProviders([{ ...provider, models: [], model_catalog: ['v2', 'opaque', 'fabled'] }]);
  assert.deepEqual(cockpit.providers[0].model_catalog, ['fabled']);
  assert.equal(cockpit.preferredProvider({ default_provider: 'gemini', default_model: old.model_id }), undefined);
});

test('blocked configuration changes and raw session selections never reach the worker', async t => {
  t.mock.method(cockpit, 'pushToast', () => {});
  await cockpit.hydrateFromBootstrap(data, false);
  const config = t.mock.method(transport, 'updateProviderConfig', async () => {});
  const selection = t.mock.method(transport, 'updateSessionModel', async () => {});
  const before = JSON.stringify(cockpit.providers);
  for (const patch of [
    { binary: '/tmp/.claude/versions/1' }, { model_catalog: ['openai/gpt', 'vendor/haiku'] },
    { base_url: 'https://%61nthropic.com/v1' }, { name: 'Claude personal' }, { transport: 'claude_cli' }
  ]) {
    await cockpit.updateProviderConfig('opencode', patch);
    assert.equal(await cockpit.addProvider({ id: 'other', name: 'Other', ...patch }), false);
  }
  assert.equal(await cockpit.selectModel('opencode', route.model_id), false);
  assert.equal(cockpit.reflectModel('history', 'opencode', route.model_id), false);
  assert.equal(selection.mock.callCount(), 0);
  assert.equal(config.mock.callCount(), 0);
  assert.equal(JSON.stringify(cockpit.providers), before);
});

test('legacy instructions never appear in the drawer and unsupported saves do not write', async t => {
  const ws = { id: 'docs' };
  const docs = ['AGENTS.md', 'CLAUDE.md'].map(file => ({ label: 'Global ' + file, path: '/home/' + file }));
  cockpit.applyWorkspaceSnapshot(ws, { instructions: docs, wiki_pages: [] });
  assert.deepEqual(ws.instructions, [docs[0]]);
  const save = t.mock.method(transport, 'saveGlobalInstruction', async () => docs);
  cockpit.workspaces = [ws];
  t.mock.method(cockpit, 'pushToast', () => {});
  const previous = cockpit.isDesktop;
  t.after(() => { cockpit.isDesktop = previous; });
  cockpit.isDesktop = true;
  assert.equal(await cockpit.saveGlobalInstruction('CLAUDE.md', 'skip', ws.id), false);
  assert.equal(save.mock.callCount(), 0);
  assert.equal(await cockpit.saveGlobalInstruction('AGENTS.md', 'keep', ws.id), true);
  assert.deepEqual(cockpit.workspaces[0].instructions, [docs[0]]);
});

test('manual pins, stale roles, triggers, workflow overrides and presets fail before any request', async t => {
  const client = new CockpitTransport();
  client.isDesktop = true;
  const send = t.mock.method(client, 'requestJson', async () => {});
  const role = { provider: route.provider_id, model: route.model_id };
  const settings = { ...defaults(), ...route };
  assert.equal(readPreset('stale', settings).settings.model_id, route.model_id);
  assert.throws(() => preset('bad', settings), /supported/);
  assert.throws(() => stackRequest('w', { id: 'demo' }, [], settings), /supported/);
  for (const run of [
    () => client.consult(route), () => client.previewConsult(route),
    () => client.sendDesktopTurn({ providerId: 'gemini', modelId: 'Claude-Sonnet-5-5' }),
    () => client.updateSessionModel('s', 'gemini', 'opus4'), () => client.saveGlobalInstruction('CLAUDE.md', 'x'),
    () => client.startWorkflowRun({ providerId: 'claudePersonal', modelId: 'm' }),
    () => client.applyTeam({ changes: { driver: role, roles: [] } }),
    () => client.applyTeam({ changes: { roles: [role] } }),
    () => client.board('s', { action: 'role', role }), () => client.changePlan('s', { op: 'send', expected: role }),
    () => client.collaborate('s', { action: 'background', turn: route }),
    () => client.saveTrigger('old', { trigger: role }),
    () => client.saveWorkflow('w', { definition: { steps: [{ kind: 'skill', ...role, provider_role: 'review' }] } }),
    () => client.validateWorkflow({ definition: { steps: [], review_fallback: role } }),
    () => client.previewLocalRun(route), () => client.startLocalRun({ request: {}, models: [route] }, 'k')
  ]) await assert.rejects(run, /supported/);
  assert.equal(send.mock.callCount(), 0);
});

test('a replaced worker without policy support can show history and stop work but cannot start it', async t => {
  const client = new CockpitTransport();
  client.isDesktop = true;
  let supported = true;
  const sent = [];
  t.mock.method(client, 'getConnection', async () => ({ base_url: 'https://example.invalid', token: 'fixture' }));
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    const path = new URL(url).pathname;
    if (path === '/api/capabilities') return Response.json({ capabilities: { model_policy_v1: supported } });
    if (path === '/api/bootstrap') return Response.json(data);
    if (path === '/api/sessions/s/board') return Response.json({
      roles: [{ provider: 'mock', model: 'haiku' }, { provider: 'opencode', model: 'openai/gpt' }], cards: [old]
    });
    sent.push([init.method, path]);
    return Response.json({});
  });
  assert.equal((await client.bootstrap()).modelPolicy, true);
  await client.consult({ provider_id: 'opencode', model_id: 'openai/gpt' });
  supported = false;
  for (const run of [
    () => client.consult({ provider_id: 'codex', model_id: 'gpt' }),
    () => client.sendDesktopTurn({ providerId: 'gemini', modelId: 'gemini-pro', attachments: [] }),
    () => client.tickTrigger('t'), () => client.controlLocalRun('stack', 'resume'),
    () => client.decideGate('r', 'g', 1, { action: 'approve' }),
    () => client.resumeWorkflowRun('r'), () => client.collaborate('s', { action: 'wake' }),
    () => client.startWorkflowRun({ providerId: 'codex', modelId: 'gpt' })
  ]) await assert.rejects(run, /Update the worker/);
  assert.equal((await client.bootstrap()).modelPolicy, false);
  const board = await client.board('s');
  assert.deepEqual(board.roles, [{ provider: 'opencode', model: 'openai/gpt' }]);
  assert.deepEqual(board.cards, [old]);
  await client.abortWorkflowRun('r');
  await client.controlLocalRun('stack', 'stop');
  assert.deepEqual(sent, [['POST', '/api/consult'], ['POST', '/api/runs/r/abort'], ['POST', '/api/local-runs/stack/stop']]);
});
