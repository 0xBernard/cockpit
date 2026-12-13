import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const { WORKFLOW_TEMPLATES, createDefaultStep } =
  await server.ssrLoadModule('/src/lib/components/workflows/workflowTemplates.ts');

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

test('the review template blocks both highest findings severities', () => {
  const review = WORKFLOW_TEMPLATES.find((t) => t.key === 'review-count-loop').build('review');
  const audit = review.steps.find((s) => s.id === 'audit');
  const guard = review.steps.find((s) => s.kind === 'count');
  assert.equal(audit.output.schema, 'findings');
  assert.equal(guard.source_step, audit.id);
  assert.equal(guard.file, audit.output.file);
  assert.deepEqual(guard.filter, { field: 'severity', in: ['CRITICAL', 'MAJOR'] });
  for (const severity of ['CRITICAL', 'MAJOR', 'MINOR', 'NIT']) assert.ok(audit.prompt.includes(severity));
});

test('triage scripts capture the expected JSON files and checks can ask for human review', () => {
  const triage = WORKFLOW_TEMPLATES.find((t) => t.key === 'triage-fix-ship').build('triage');
  const scripts = triage.steps.filter((s) => s.kind === 'script');
  assert.deepEqual(scripts.map((s) => s.capture_stdout_as), ['items.json', 'result.json']);
  for (const step of scripts) {
    assert.equal(step.capture_stdout_as, step.output.file);
    const sample = JSON.parse(step.command.slice('echo '.length).replace(/^'|'$/g, ''));
    if (step.id === 'fetch') assert.ok(sample.items.length > 0);
    else assert.equal(sample.ok, true);
  }
  for (const kind of ['check', 'count']) {
    const human = createDefaultStep(kind, scripts, scripts.length);
    assert.equal(human.fix_step, '');
    assert.equal(human.max_auto_fix_attempts, 0);
    const automated = createDefaultStep(kind, triage.steps, triage.steps.length);
    assert.equal(automated.fix_step, 'fix');
    assert.equal(automated.max_auto_fix_attempts, 1);
  }
});

test('a required manual trigger payload reaches the run API before any work starts', async () => {
  await cockpit.openWorkflowLauncher(target);
  cockpit.workflows = [{ ...local, steps: [{ kind: 'skill' }], trigger_input_step: 'summarize' }];
  const opts = { ...target, lockProvider: false };
  const requests = [];
  transport.startWorkflowRun = async (params) => {
    requests.push(params);
    return { id: 'with-data', session_id: params.sessionId, status: 'running' };
  };
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', opts), false);
  assert.equal(requests.length, 0);
  const payload = { audience: 'volunteers', limit: 10 };
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', { ...opts, payload }), true);
  assert.deepEqual(requests[0].payload, payload);
});

test('a disabled AI provider does not block script-only runs', async () => {
  await cockpit.openWorkflowLauncher(target);
  cockpit.providers[0].enabled = false;
  const opts = { ...target, lockProvider: false };
  cockpit.workflows = [{ ...local, steps: [{ kind: 'skill' }] }];
  transport.startWorkflowRun = async () => ({ id: 'script', status: 'running' });
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', opts), false);
  cockpit.workflows = [{ ...local, steps: [{ kind: 'script' }] }];
  assert.equal(await cockpit.startWorkflow(target.id, 'Test', opts), true);
});
