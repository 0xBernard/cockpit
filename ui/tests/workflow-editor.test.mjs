import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const { render } = await server.ssrLoadModule('svelte/server');
const { filterWorkflows, findWorkflow, triggerInterval } = await server.ssrLoadModule('/src/lib/utils/workflows.ts');
const { default: WorkflowPreview } =
  await server.ssrLoadModule('/src/lib/components/workflows/WorkflowPreview.svelte');

const { WORKFLOW_TEMPLATES, createDefaultStep, createDefaultTriggerDef } =
  await server.ssrLoadModule('/src/lib/components/workflows/workflowTemplates.ts');

const target = { id: 'report', scope: 'workspace', workspaceId: 'atlas' };
const local = { id: 'report', scope: 'workspace', workspace_id: 'atlas' };
const other = { id: 'unrelated', scope: 'global' };
const chat = { id: 'chat', mode: 'chat', workspace_id: null, status: 'idle', messages: [], bindings: [] };
const startWorkflowRun = transport.startWorkflowRun;

beforeEach(() => {
  cockpit.isDesktop = true;
  cockpit.pushToast = () => {};
  cockpit.liveProviderIds = ['codex'];
  cockpit.providers = [{
    id: 'codex', transport: 'codex_cli', enabled: true, health: { reachable: true, authenticated: true },
    models: [{ model_id: 'test', display_name: 'Test' }]
  }];
  cockpit.workspaces = [{ id: 'beacon', name: 'Beacon' }, { id: 'atlas', name: 'Atlas' }];
  cockpit.sessions = [{ ...chat }];
  cockpit.composerDrafts.clear();
  cockpit.activeSessionId = chat.id;
  cockpit.workflowRuns = [];
  cockpit.workflows = [other];
  cockpit.launchTarget = null;
  cockpit.openWorkflowEditor();
  transport.listWorkflows = async (id) => id === 'atlas' ? [other, local] : [other];
  transport.listSkills = async () => [];
  transport.listTriggers = async () => [];
  transport.startWorkflowRun = startWorkflowRun;
  transport.createSession = async (attrs) => ({ ...chat, ...attrs, id: 'created' });
});

test('workflow search matches steps and skills without substituting a hidden selection', () => {
  const workflows = [
    { ...local, title: 'Weekly brief', description: 'Collect feedback', steps: [
      { id: 'audit', title: 'Inspect changes', skill: 'review-diff' }
    ] },
    { ...other, title: 'Another workflow', steps: [] }
  ];
  assert.equal(filterWorkflows(workflows, '  '), workflows);
  for (const query of ['report', ' BRIEF  Feedback ', 'inspect', 'audit', 'REVIEW-diff']) {
    const matches = filterWorkflows(workflows, query);
    assert.deepEqual(matches, [workflows[0]]);
    assert.equal(findWorkflow(matches, other.id, 'global', 'atlas'), undefined);
  }
  assert.deepEqual(filterWorkflows(workflows, 'no match'), []);
});

test('step preview distinguishes checks, scripts and configured skill access', () => {
  const steps = [
    { id: 'plan', kind: 'skill', title: 'Plan', skill: 'review-diff', sandbox: 'read_only' },
    { id: 'edit', kind: 'skill', title: 'Edit', sandbox: 'workspace_write', network: true },
    { id: 'test', kind: 'check', title: 'Test', default_command: 'auto' },
    { id: 'lint', kind: 'check', title: 'Lint', default_command: 'unused command', skipped: true },
    { id: 'log', kind: 'script', title: 'Log', default_command: 'git log --oneline' }
  ];
  const { body } = render(WorkflowPreview, { props: { steps } });
  assert.match(body, /review-diff · Read only/);
  assert.match(body, /Workspace write · Network/);
  assert.match(body, /2 commands/);
  assert.match(body, /Detect the project/);
  assert.match(body, /git log --oneline/);
  assert.match(body, /Skipped/);
  assert.doesNotMatch(body, /unused command/);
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

test('the launcher sends the advertised plan hash without overriding the planner', async (t) => {
  t.mock.method(transport, 'getCapabilities', async () => ({ capabilities: { model_policy_v1: true } }));
  const plan_approval = {
    definition_sha256: 'ab'.repeat(32), before_first_write: true, enforces_definition_pin: true
  };
  const workflow = { ...local, steps: [{ kind: 'skill' }] };
  transport.listWorkflows = async () => [{ ...workflow, plan_approval }];
  await cockpit.openWorkflowLauncher(target);
  t.mock.method(transport, 'getConnection', async () => ({ base_url: 'http://localhost', token: 'fixture' }));
  const requests = [];
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    requests.push(JSON.parse(options.body));
    return Response.json({ id: String(requests.length), session_id: 'created', status: 'completed' });
  });
  const start = (lockProvider) => cockpit.startWorkflow(target.id, 'Test', { ...target, lockProvider });
  assert.equal(await start(true), false);
  assert.equal(requests.length, 0);
  assert.equal(await start(false), true);
  assert.equal(requests[0].expected_definition_sha256, plan_approval.definition_sha256);
  assert.equal(requests[0].expected_scope, 'workspace');
  assert.equal(requests[0].lock_provider, false);
  cockpit.workflows = [workflow];
  assert.equal(await start(true), true);
  assert.equal('expected_definition_sha256' in requests[1], false);
  assert.equal(requests[1].lock_provider, true);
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

test('launching in another project keeps drafts separate and only consumes the submitted text', async (t) => {
  const attachment = { id: 'doc', name: 'README.md', path: 'README.md', kind: 'workspace_file' };
  cockpit.updateComposerDraft(chat.id, { text: 'Original chat' });
  await cockpit.openWorkflowLauncher(target);
  const id = cockpit.activeSession.id;
  assert.notEqual(id, chat.id);
  assert.equal(cockpit.composerDrafts.has(id), false);
  cockpit.updateComposerDraft(id, { text: 'New goal', attachments: [attachment] });
  const start = () => cockpit.startWorkflow(target.id, 'New goal', { ...target, lockProvider: false });
  const send = t.mock.method(transport, 'startWorkflowRun', async () => { throw new Error('offline'); });
  assert.equal(await start(), false);
  assert.equal(cockpit.composerDrafts.get(id).text, 'New goal');
  send.mock.mockImplementation(async () => {
    cockpit.updateComposerDraft(id, { text: 'Next message' });
    return { id: 'first', session_id: id, status: 'completed' };
  });
  assert.equal(await start(), true);
  assert.equal(cockpit.composerDrafts.get(id).text, 'Next message');
  send.mock.mockImplementation(async () => ({ id: 'second', session_id: id, status: 'running' }));
  cockpit.updateComposerDraft(id, { text: ' New goal ' });
  assert.equal(await start(), true);
  assert.deepEqual(cockpit.composerDrafts.get(id), { text: '', attachments: [attachment] });
  cockpit.updateComposerDraft(id, { attachments: [] });
  assert.equal(cockpit.composerDrafts.has(id), false);
  assert.equal(cockpit.composerDrafts.get(chat.id).text, 'Original chat');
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

test('Start rechecks workflow scope and project after a reload', async (t) => {
  await cockpit.openWorkflowLauncher(target);
  const start = t.mock.method(transport, 'startWorkflowRun', async () => ({ id: 'unexpected' }));
  for (const workflows of [[], [{ ...local, scope: 'global' }], [{ ...local, workspace_id: 'beacon' }]]) {
    cockpit.workflows = workflows;
    assert.equal(await cockpit.startWorkflow(target.id, 'Test', { ...target, lockProvider: false }), false);
  }
  assert.equal(start.mock.callCount(), 0);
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
    assert.equal(step.command, '');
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

test('managed trigger cadence takes precedence over the minute fallback', () => {
  const trigger = { every_minutes: 1, managed_poll_seconds: 5 };
  assert.equal(triggerInterval(trigger), '5s');
  assert.equal(triggerInterval({ ...trigger, managed_poll_seconds: 17 }), '17s');
  assert.equal(triggerInterval({ ...trigger, managed_poll_seconds: null }), '1m');
  assert.equal(triggerInterval({ every_minutes: 20 }), '20m');
});

test('the flight plan shows the actual cadence of a managed trigger', async () => {
  const { default: FlightPlanCanvas } =
    await server.ssrLoadModule('/src/lib/components/workflows/FlightPlanCanvas.svelte');
  const trigger = { enabled: true, every_minutes: 1, managed_poll_seconds: 5 };
  const props = {
    definition: { id: 'managed', title: 'Managed', description: '', trigger, steps: [] },
    scope: 'global', selectedStepIdx: null, issues: []
  };
  const { body } = render(FlightPlanCanvas, { props });
  assert.match(body, /EVERY 5s/);
  assert.doesNotMatch(body, /EVERY 1m/i);
});

test('new polling triggers require independent account and model choices', () => {
  const draft = createDefaultTriggerDef({
    workspacePath: '/example', allowedWorkflows: ['example'],
    provider: 'active-chat', model: 'first-in-catalog'
  });
  assert.equal(draft.provider, '');
  assert.equal(draft.model, '');
  assert.equal(draft.enabled, false);
  assert.deepEqual(draft.allowed_workflows, ['example']);
});
