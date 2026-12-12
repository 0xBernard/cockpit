import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { cockpit, transport } from './workflow-test-env.mjs';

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

test('a fast workflow can finish over the event stream before Start returns', async () => {
  await cockpit.openWorkflowLauncher(target);
  transport.startWorkflowRun = async ({ sessionId }) => {
    const run = { id: 'instant', session_id: sessionId, status: 'running' };
    cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, status: 'completed' } });
    return run;
  };
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', { ...target, lockProvider: false }), true);
  assert.deepEqual(cockpit.workflowRuns.map((r) => r.status), ['completed']);
});
