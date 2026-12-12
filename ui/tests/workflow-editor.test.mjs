import assert from 'node:assert/strict';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { createServer } from 'vite';

// Compile the actual Svelte store without starting a web server or calling a provider.
const server = await createServer({
  root: fileURLToPath(new URL('../', import.meta.url)),
  configFile: false,
  plugins: [svelte()],
  resolve: { alias: { $lib: fileURLToPath(new URL('../src/lib', import.meta.url)) } },
  server: { middlewareMode: true, hmr: false, watch: null, ws: false },
  optimizeDeps: { noDiscovery: true }
});
after(() => server.close());
const { cockpit } = await server.ssrLoadModule('/src/lib/stores/cockpit.svelte.ts');
const { transport } = await server.ssrLoadModule('/src/lib/transport/client.ts');

const target = { id: 'report', scope: 'workspace', workspaceId: 'atlas' };
const local = { id: 'report', scope: 'workspace', workspace_id: 'atlas' };
const other = { id: 'unrelated', scope: 'global' };
const chat = { id: 'chat', mode: 'chat', workspace_id: null, status: 'idle', messages: [], bindings: [] };

beforeEach(() => {
  cockpit.isDesktop = true;
  cockpit.pushToast = () => {};
  cockpit.providers = [{
    id: 'codex', enabled: true, health: { reachable: true },
    models: [{ model_id: 'test', display_name: 'Test' }]
  }];
  cockpit.workspaces = [{ id: 'beacon', name: 'Beacon' }, { id: 'atlas', name: 'Atlas' }];
  cockpit.sessions = [{ ...chat }];
  cockpit.activeSessionId = chat.id;
  cockpit.workflowRuns = [];
  cockpit.workflows = [other];
  cockpit.launchTarget = null;
  cockpit.openWorkflowEditor();
  transport.listWorkflows = async (id) => id === 'atlas' ? [other, local] : [other];
  transport.listSkills = async () => [];
  transport.listTriggers = async () => [];
  transport.createSession = async (attrs) => ({ ...chat, ...attrs, id: 'created' });
});

test('Run from chat uses the selected local workflow and project through Start', async () => {
  await cockpit.openWorkflowLauncher(target);
  assert.equal(cockpit.workflowPickerOpen, true);
  assert.equal(cockpit.activeWorkspace.id, 'atlas');
  assert.equal(cockpit.sessions.find((s) => s.id === 'chat').mode, 'chat');
  assert.deepEqual(cockpit.launchTarget, target);
  let request;
  transport.startWorkflowRun = async (params) => {
    request = params;
    return { id: 'run', session_id: params.sessionId, status: 'running' };
  };
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', { ...target, lockProvider: true }), true);
  assert.equal(request.workflowId, 'report');
  assert.equal(request.expectedScope, 'workspace');
  assert.equal(request.workspaceId, 'atlas');
  assert.equal(request.sessionId, 'created');
  assert.equal(request.lockProvider, true);
});

test('a missing, shadowed or wrong-project workflow never falls back to the first result', async () => {
  for (const entries of [[other], [other, { ...local, scope: 'global' }], [{ ...local, workspace_id: 'beacon' }]]) {
    transport.listWorkflows = async () => entries;
    await cockpit.openWorkflowLauncher(target);
    assert.equal(cockpit.workflowPickerOpen, false);
    assert.equal(cockpit.activeView, 'workflows');
    assert.equal(cockpit.sessions.length, 1);
  }
});

test('a slower inventory request cannot overwrite the new project', async () => {
  let finish;
  const slow = new Promise((resolve) => { finish = resolve; });
  transport.listWorkflows = (id) => id === 'beacon' ? slow : Promise.resolve([local]);
  const old = cockpit.refreshWorkflowsAndSkills('beacon');
  assert.equal(await cockpit.refreshWorkflowsAndSkills('atlas'), true);
  finish([other]);
  assert.equal(await old, false);
  assert.deepEqual(cockpit.workflows, [local]);
});

test('switching projects after opening the launcher stops Start', async () => {
  await cockpit.openWorkflowLauncher(target);
  let started = false;
  transport.startWorkflowRun = async () => { started = true; };
  cockpit.activeSession.workspace_id = 'beacon';
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', { ...target, lockProvider: false }), false);
  assert.equal(started, false);
});
