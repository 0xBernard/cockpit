import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { cockpit, GateConflictError, server, transport } from './workflow-test-env.mjs';

const { activeGate, canResumeRun, elapsed, runEnd, runOrder, timeline, totals } =
  await server.ssrLoadModule('/src/lib/components/workflows/runTimeline.ts');

const plan = { id: 'plan', kind: 'skill', title: 'Draft' };
const check = { id: 'verify', kind: 'script', title: 'Verify' };
const failed = { id: 'first', step_idx: 1, step_kind: 'script', attempt: 1, status: 'failed', ended_at: '2026-01-01T10:00:02Z' };
const gate = { id: 'review', step_idx: 1, step_kind: 'gate', is_escalation: true, status: 'awaiting_decision' };
const run = {
  id: 'r', session_id: 's', status: 'awaiting_decision', current_step_idx: 1,
  definition_json: JSON.stringify({ steps: [plan, check, { id: 'publish', kind: 'gate' }] }),
  updated_at: '2026-01-01T10:00:03Z',
  steps: [{ id: 'a', step_idx: 0, step_kind: 'skill', status: 'completed', ended_at: failed.ended_at }, failed, gate]
};

beforeEach(() => {
  cockpit.isDesktop = true;
  cockpit.pushToast = () => {};
  cockpit.workflowRuns = [run];
  cockpit.sessions = [];
  cockpit.activeSessionId = 'unrelated-chat';
  cockpit.openWorkflowRuns(run.id);
});

test('escalation, revision, and retry preserve history at the original step index', () => {
  assert.equal(activeGate(run).id, gate.id);
  const rows = timeline(run);
  assert.deepEqual(rows.map((r) => r.state), ['completed', 'awaiting_decision', 'pending']);
  assert.equal(rows[1].title, 'Verify');
  assert.deepEqual(rows[1].attempts.map((a) => a.id), ['first', 'review']);

  const revised = { ...run, current_step_idx: 0, status: 'running' };
  assert.equal(activeGate(revised), null);
  assert.deepEqual(timeline(revised).map((r) => r.state), ['running', 'pending', 'pending']);

  const decided = { ...gate, status: 'completed', decision: 'revise' };
  const retry = { ...failed, id: 'second', attempt: 2, status: 'completed' };
  const next = { ...run, status: 'completed', steps: [
    ...run.steps.slice(0, 2), decided, retry, { step_idx: 2, status: 'skipped' }
  ] };
  assert.deepEqual(timeline(next).map((r) => r.state), ['completed', 'completed', 'skipped']);
  assert.equal(timeline(next)[1].attempts.length, 3);
  const override = { ...decided, decision: 'approved' };
  assert.equal(timeline({ ...next, steps: [failed, override] })[1].state, 'overridden');
});

test('recovered runs stop the clock, retain recorded steps without a definition, and sort above active runs', () => {
  const recovered = { ...run, status: 'unknown', definition_json: '{', steps: [{ ...failed, step_title: 'Saved title' }] };
  const [row] = timeline(recovered);
  assert.equal(row.title, 'Saved title');
  assert.equal(row.state, 'unknown');
  assert.equal(elapsed(failed.ended_at, runEnd(recovered), Date.now()), '1s');
  assert.equal(runEnd(run), null);
  assert.equal(elapsed('invalid', null, Date.now()), '—');
  const running = { ...run, status: 'running' };
  const finished = { ...run, status: 'completed' };
  assert.deepEqual([finished, running, recovered].sort(runOrder), [recovered, running, finished]);
});

test('usage includes retries exactly once, with a live message fallback and no unrelated chat tokens', () => {
  const usage = { input_tokens: 100, output_tokens: 20, cache_read_tokens: 10, reasoning_tokens: 3, usage_source: 'reported' };
  const provider = { id: 'p', input_price_per_mtok: 2, output_price_per_mtok: 5 };
  const step = { step_kind: 'skill', assistant_message_id: 'first', assistant_provider_id: 'p', usage };
  const live = { step_kind: 'skill', assistant_message_id: 'second' };
  const messages = new Map([
    ['first', { provider_id: 'p', usage: { ...usage, input_tokens: 500 } }],
    ['second', { provider_id: 'p', usage: { ...usage, usage_source: 'estimated' } }],
    ['unrelated', { provider_id: 'p', usage }]
  ]);
  const all = totals([step, failed, gate, live], messages, [provider]);
  assert.equal(all.tokens, 240);
  assert.equal(all.cost, 0.0006);
  assert.equal(all.estimated, true);
  assert.equal(all.partial, false);
  assert.equal(totals([step], messages, []).cost, null);
  const incomplete = totals([step, { ...live, usage: { input_tokens: 10 } }], messages, [provider]);
  assert.equal(incomplete.tokens, 130);
  assert.equal(incomplete.partial, true);
  assert.equal(incomplete.cost, null);
  assert.equal(totals([live], new Map(), [provider]).tokens, null);
});

test('history refresh preserves new events and deletions, even with the same timestamp', async () => {
  const removed = { ...run, id: 'removed' };
  cockpit.workflowRuns = [run, removed];
  let finish;
  transport.listWorkflowRuns = () => new Promise((resolve) => { finish = resolve; });
  const refreshing = cockpit.refreshWorkflowRuns();
  cockpit.workflowRuns = cockpit.workflowRuns.filter((r) => r.id !== removed.id);
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, status: 'completed' } });
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, id: 'new', status: 'running' } });
  finish([run, removed, { ...run, id: 'historical' }]);
  await refreshing;
  assert.deepEqual(Object.fromEntries(cockpit.workflowRuns.map((r) => [r.id, r.status])), {
    r: 'completed', new: 'running', historical: 'awaiting_decision'
  });
  transport.listWorkflowRuns = async () => { throw new Error('offline'); };
  await cockpit.refreshWorkflowRuns();
  assert.match(cockpit.runsError, /offline/);
  assert.equal(cockpit.refreshingRuns, false);
  assert.equal(cockpit.workflowRuns.length, 3);
});

test('aborting history does not mark a new chat idle, but the matching workflow can settle its turn', () => {
  const messages = ['old', 'chat'].map((id) => ({ id, role: 'assistant', tool_invocations: [], warnings: [] }));
  cockpit.sessions = [{ id: run.session_id, status: 'streaming', messages, bindings: [] }];
  const session = cockpit.sessions[0];
  const old = { ...run, status: 'aborted', steps: [{ assistant_message_id: 'old' }] };
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: old });
  assert.equal(session.status, 'streaming');
  cockpit.applyTurnEvent(session, session.messages[0], {}, {}, {
    type: 'turn_complete', stop_reason: 'cancelled'
  }, Date.now());
  assert.equal(session.messages[0].stop_reason, 'cancelled');
  assert.equal(session.status, 'streaming');
  const active = { ...old, id: 'another', steps: [{ assistant_message_id: 'chat' }] };
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: active });
  assert.equal(session.status, 'idle');
});

test('Stop and Escape target only the active workflow, and still stop an ordinary chat', async (t) => {
  cockpit.activeSessionId = run.session_id;
  cockpit.sessions = [{ id: run.session_id, status: 'streaming' }];
  const previous = { ...run, id: 'old', status: 'interrupted' };
  cockpit.workflowRuns = [previous, { ...run, status: 'running' }];
  const cancelChat = t.mock.method(transport, 'cancelDesktopTurn', async () => {});
  const abort = t.mock.method(transport, 'abortWorkflowRun', async () => ({ ...run, status: 'aborted' }));
  await Promise.all([cockpit.stopActiveTurn(), cockpit.stopActiveTurn()]);
  assert.equal(abort.mock.callCount(), 1);
  assert.equal(abort.mock.calls[0].arguments[0], run.id);
  assert.equal(cancelChat.mock.callCount(), 0);
  assert.equal(cockpit.workflowRuns[0].status, 'interrupted');
  await cockpit.stopActiveTurn();
  assert.equal(cancelChat.mock.calls[0].arguments[0], run.session_id);
});

test('an approval in one run cannot swallow an abort in another or submit twice', async () => {
  const other = { ...run, id: 'other', session_id: 'elsewhere' };
  cockpit.workflowRuns = [run, other];
  const calls = [];
  let finish;
  transport.decideGate = (id, _gate, _revision, decision) => {
    calls.push([id, decision.action]);
    if (id === run.id) return new Promise((resolve) => { finish = resolve; });
    return Promise.resolve({ ...other, status: 'aborted' });
  };
  const approve = () => cockpit.decideWorkflowGate(run.id, gate.id, 1, { action: 'approve' });
  const pending = approve();
  await approve();
  await cockpit.decideWorkflowGate(other.id, 'other-gate', 1, { action: 'abort' });
  assert.deepEqual(calls, [[run.id, 'approve'], [other.id, 'abort']]);
  assert.equal(cockpit.workflowRuns[1].status, 'aborted');
  assert.equal(cockpit.pendingRunActions.has(run.id), true);
  assert.equal(cockpit.pendingRunActions.has(other.id), false);
  finish({ ...run, status: 'completed' });
  await pending;
  assert.equal(cockpit.pendingRunActions.size, 0);
});

test('a gate conflict refreshes the decision, and a late resume cannot roll back a completed step', async () => {
  transport.decideGate = async () => { throw new GateConflictError('updated', { ...run, status: 'unknown' }); };
  await cockpit.decideWorkflowGate(run.id, gate.id, 1, { action: 'approve' });
  assert.equal(cockpit.workflowRuns[0].status, 'unknown');
  assert.equal(cockpit.pendingRunActions.size, 0);
  let confirmation;
  transport.resumeWorkflowRun = async (id, confirm) => {
    confirmation = confirm;
    cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, status: 'completed' } });
    return { ...run, status: 'running' };
  };
  await cockpit.resumeWorkflow(run.id, true);
  assert.equal(confirmation, true);
  assert.equal(cockpit.workflowRuns[0].status, 'completed');
});

test('a delayed conflict or event cannot reopen a finished run', async () => {
  transport.decideGate = async () => {
    cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, status: 'completed' } });
    throw new GateConflictError('Moved on', { ...run, status: 'running' });
  };
  await cockpit.decideWorkflowGate(run.id, gate.id, 1, { action: 'abort' });
  assert.equal(cockpit.workflowRuns[0].status, 'completed');
  cockpit.applyWorkflowEvent({ type: 'gate_awaiting_decision', run, gate });
  assert.equal(cockpit.workflowRuns[0].status, 'completed');
  transport.listWorkflowRuns = async () => [run];
  await cockpit.refreshWorkflowRuns();
  assert.equal(cockpit.workflowRuns[0].status, 'completed');
});

test('reconnecting while an abort arrives keeps the final result over the old snapshot', async (t) => {
  cockpit.bootstrapped = true;
  t.mock.method(transport, 'getConnection', async () => ({ mode: 'local_attached', label: 'fixture' }));
  t.mock.method(transport, 'bootstrap', async () => {
    cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...run, status: 'aborted' } });
    return {
      workflow_runs: [run], workspaces: [], providers: [], usage_events: [], quotas: [],
      sessions: [{ id: run.session_id, status: 'idle', messages: [], bindings: [] }]
    };
  });
  await cockpit.resyncFromDaemon();
  assert.equal(cockpit.syncProblem, '');
  assert.equal(cockpit.workflowRuns[0].status, 'aborted');
});

test('an unchanged refresh does not swallow a successful decision when its event was missed', async () => {
  transport.listWorkflowRuns = async () => [structuredClone(run)];
  transport.decideGate = async () => {
    await cockpit.refreshWorkflowRuns();
    return { ...run, status: 'running' };
  };
  await cockpit.decideWorkflowGate(run.id, gate.id, 1, { action: 'approve' });
  assert.equal(cockpit.workflowRuns[0].status, 'running');
});

test('abort handles a completed run honestly and does not bring back deleted history', async () => {
  const notices = [];
  cockpit.pushToast = (message) => notices.push(message);
  transport.abortWorkflowRun = async () => ({ ...run, status: 'completed' });
  await cockpit.abortWorkflow(run.id);
  assert.equal(cockpit.workflowRuns[0].status, 'completed');
  assert.match(notices[0], /completed/i);
  cockpit.workflowRuns = [run];
  transport.abortWorkflowRun = async () => {
    cockpit.workflowRuns = [];
    return { ...run, status: 'aborted' };
  };
  await cockpit.abortWorkflow(run.id);
  assert.equal(cockpit.workflowRuns.length, 0);
});

test('artifact preview selects the exact attempt, rejects invalid paths and caps large files', async (t) => {
  const signal = new AbortController().signal;
  const step = { run_id: 'r', step_id: 'verify', attempt: 2 };
  const request = t.mock.method(globalThis, 'fetch', async () => new Response('a'.repeat(270000)));
  t.mock.method(transport, 'getConnection', async () => ({ base_url: 'http://localhost', token: 'test' }));
  await assert.rejects(transport.readStepArtifact(step, '../file.txt', signal), /Invalid artifact/);
  assert.equal(request.mock.callCount(), 0);
  const output = await transport.readStepArtifact(step, 'sub/my file.txt', signal);
  assert.equal(request.mock.calls[0].arguments[0], 'http://localhost/api/runs/r/artifacts/steps/verify/attempt-2/sub/my%20file.txt');
  assert.equal(request.mock.calls[0].arguments[1].redirect, 'error');
  assert.equal(output.indexOf('\n'), 256 * 1024);
  assert.match(output, /Preview limited/);
  request.mock.mockImplementation(async () => new Response(new Uint8Array([1, 2])));
  await assert.rejects(transport.readStepArtifact(step, 'file.bin', signal), /Preview is available/);
});

test('live trigger events attach output to the new session without switching chat or duplicating a replay', async () => {
  const created = {
    type: 'session_created',
    session: { id: run.session_id, mode: 'work', messages: [], bindings: [], status: 'idle' }
  };
  const previousSessionId = cockpit.activeSessionId;
  cockpit.applyWorkflowEvent(created);
  const message = { session_id: run.session_id, provider_id: 'codex', model_id: 'test', content_md: '', tool_invocations: [] };
  cockpit.applyWorkflowEvent({
    type: 'step_turn_started', run: { ...run, status: 'running' }, step: { step_id: 'plan' },
    session_title: 'Automatic review',
    user_message: { ...message, id: 'user', role: 'user' },
    assistant_message: { ...message, id: 'model', role: 'assistant' }
  });
  cockpit.applyWorkflowEvent(created);
  assert.equal(cockpit.sessions.length, 1);
  const [session] = cockpit.sessions;
  assert.equal(session.status, 'streaming');
  assert.equal(cockpit.activeSessionId, previousSessionId);
  const assistant = session.messages.find((m) => m.id === 'model');
  cockpit.applyTurnEvent(session, assistant, {}, {}, { type: 'text_delta', text: 'First line' }, Date.now());
  assert.equal(assistant.content_md, 'First line');
  assert.equal(cockpit.activeView, 'runs');
  await cockpit.openRunSession(run);
  assert.equal(cockpit.activeSessionId, session.id);
  assert.equal(cockpit.activeView, 'chat');
});

test('only standalone interrupted and uncertain workflows offer resume', () => {
  for (const status of ['interrupted', 'unknown']) {
    assert.equal(canResumeRun({ status }), true);
    assert.equal(canResumeRun({ status, idempotency_key: 'import:1' }), true);
    assert.equal(canResumeRun({ status, idempotency_key: 'local-stack:1' }), false);
  }
  for (const status of ['aborted', 'running', 'awaiting_decision', 'completed']) {
    assert.equal(canResumeRun({ status }), false);
  }
});

test('compact reconnect shows active rows before provider probes and ignores older same-second events', async (t) => {
  cockpit.bootstrapped = true;
  cockpit.workflowRuns = [];
  cockpit.activeSessionId = run.session_id;
  const current = { ...run, revision: 7 };
  const shell = { ...current, steps: undefined, definition_json: undefined };
  const page = { runs: [shell], next_cursor: null };
  t.mock.method(transport, 'getConnection', async () => ({ mode: 'local_attached', label: 'fixture' }));
  t.mock.method(transport, 'bootstrap', async () => ({
    active_runs: page, workflow_runs: [], workspaces: [], providers: [], usage_events: [], quotas: [],
    sessions: [{ id: run.session_id, status: 'idle', messages: [], bindings: [] }]
  }));
  let finishProbe;
  t.mock.method(transport, 'providerSnapshot', () => new Promise(resolve => { finishProbe = resolve; }));
  t.mock.method(transport, 'runSummaries', async () => page);
  let finishDetail;
  t.mock.method(transport, 'getWorkflowRun', () => new Promise(resolve => { finishDetail = resolve; }));
  await cockpit.resyncFromDaemon();
  assert.equal(cockpit.syncProblem, '');
  assert.equal(cockpit.activeWorkflowRun.summary_only, true);
  assert.equal(transport.getWorkflowRun.mock.callCount(), 1);
  const detail = cockpit.loadWorkflowRun(run.id);
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...current, revision: 9, status: 'running' } });
  cockpit.applyWorkflowEvent({ type: 'run_updated', run: { ...current, revision: 8 } });
  finishDetail(current);
  await detail;
  assert.equal(cockpit.activeWorkflowRun.status, 'running');
  assert.equal(cockpit.activeWorkflowRun.revision, 9);
  finishProbe([]);
  cockpit.compactRuns = false;
});

test('pending turn delays transcript replacement while a compact reconnect resolves a missed Stop', async (t) => {
  cockpit.bootstrapped = true;
  cockpit.workflowRuns = [{ ...run, revision: 4 }];
  const stopped = { ...run, status: 'aborted', revision: 5 };
  const empty = { runs: [], next_cursor: null };
  t.mock.method(transport, 'getConnection', async () => ({ mode: 'local_attached', label: 'fixture' }));
  t.mock.method(transport, 'bootstrap', async () => ({
    active_runs: empty, workflow_runs: [], workspaces: [], providers: [], usage_events: [], quotas: [],
    sessions: [{ id: run.session_id, status: 'idle', messages: [], bindings: [] }]
  }));
  t.mock.method(transport, 'providerSnapshot', async () => []);
  t.mock.method(transport, 'runSummaries', async () => empty);
  t.mock.method(transport, 'getWorkflowRun', async () => stopped);
  cockpit.pendingTurns.set(run.session_id, []);
  await cockpit.resyncFromDaemon();
  assert.equal(transport.bootstrap.mock.callCount(), 0);
  cockpit.pendingTurns.delete(run.session_id);
  await cockpit.resyncFromDaemon();
  assert.equal(cockpit.selectedRunId, run.id);
  assert.equal(cockpit.workflowRuns[0].status, 'aborted');
  cockpit.compactRuns = false;
});

function heldResponse() {
  let resolve, reject;
  const promise = new Promise((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

const nextTick = () => new Promise(resolve => setImmediate(resolve));

test('page one and Stop work while later active pages, the first chat and providers are pending', async t => {
  cockpit.bootstrapped = true;
  cockpit.workflowRuns = [];
  const page = heldResponse();
  const probe = heldResponse();
  const detail = heldResponse();
  const running = { ...run, status: 'running', revision: 7 };
  const { steps, definition_json, ...current } = running;
  t.mock.method(transport, 'getConnection', async () => ({ mode: 'local_attached', label: 'fixture' }));
  t.mock.method(transport, 'bootstrap', async () => ({
    active_runs: { runs: [current], next_cursor: 'page-2' }, workflow_runs: [],
    workspaces: [], providers: [], usage_events: [], quotas: [], sessions: []
  }));
  t.mock.method(transport, 'providerSnapshot', () => probe.promise);
  t.mock.method(transport, 'runSummaries', async active => active ? page.promise : { runs: [], next_cursor: null });
  t.mock.method(transport, 'getWorkflowRun', () => detail.promise);
  t.mock.method(transport, 'createSession', async args => ({ ...args, id: 'automatic', messages: [], bindings: [] }));
  t.mock.method(transport, 'abortWorkflowRun', async () => ({ ...running, revision: 8, status: 'aborted' }));
  const syncing = cockpit.resyncFromDaemon();
  await nextTick();
  assert.equal(cockpit.resyncInFlight, false);
  assert.equal(cockpit.workflowRuns[0].summary_only, true);
  assert.equal(transport.createSession.mock.callCount(), 0);
  await cockpit.abortWorkflow(run.id);
  assert.equal(cockpit.workflowRuns[0].status, 'aborted');
  cockpit.sessions = [{ id: 'manual' }];
  cockpit.activeSessionId = 'manual';
  probe.resolve([]);
  detail.resolve(running);
  page.resolve({ runs: [current, { ...current, id: 'other' }], next_cursor: null });
  await syncing;
  await nextTick();
  assert.equal(cockpit.activeSessionId, 'manual');
  assert.equal(transport.createSession.mock.callCount(), 0);
  assert.deepEqual(cockpit.workflowRuns.map(r => r.status), ['aborted', 'running']);
  cockpit.compactRuns = false;
});

test('partial or superseded active pages cannot prune unseen runs or resurrect a deletion', async t => {
  const page = heldResponse();
  const retry = t.mock.method(cockpit, 'scheduleSync', () => {});
  t.mock.method(transport, 'runSummaries', () => page.promise);
  const before = new Map([[run.id, run]]);
  const loading = cockpit.reconcileActiveRuns({ runs: [], next_cursor: '2' }, before, cockpit.snapshotEpoch);
  page.reject(new Error('page failed'));
  await loading;
  assert.equal(cockpit.workflowRuns[0].id, run.id);
  assert.match(cockpit.activeRunsError, /page failed/);
  assert.equal(retry.mock.callCount(), 1);
  const late = heldResponse();
  transport.runSummaries.mock.mockImplementation(() => late.promise);
  const old = cockpit.reconcileActiveRuns({ runs: [], next_cursor: '2' }, before, cockpit.snapshotEpoch);
  cockpit.snapshotEpoch++;
  cockpit.workflowRuns = [];
  late.resolve({ runs: [{ ...run, revision: 1 }], next_cursor: null });
  await old;
  assert.deepEqual(cockpit.workflowRuns, []);
  cockpit.activeRunsError = '';
});

test('a newer summary gets its own detail request and ignores failures from the old revision', async t => {
  const older = heldResponse();
  const newer = heldResponse();
  let calls = 0;
  t.mock.method(transport, 'getWorkflowRun', () => (calls++ ? newer : older).promise);
  cockpit.workflowRuns = [{ ...run, status: 'unknown', summary_only: true, revision: 2 }];
  assert.equal(canResumeRun(cockpit.workflowRuns[0]), false);
  const stale = cockpit.loadWorkflowRun(run.id);
  cockpit.mergeSummaries([{ ...run, revision: 3 }], new Map([[run.id, cockpit.workflowRuns[0]]]));
  const fresh = cockpit.loadWorkflowRun(run.id);
  assert.equal(calls, 2);
  newer.resolve({ ...run, revision: 3 });
  assert.equal(await fresh, true);
  older.reject(new Error('stale request'));
  assert.equal(await stale, false);
  assert.equal(cockpit.detailErrors.has(run.id), false);
  assert.equal(cockpit.workflowRuns[0].revision, 3);
  assert.ok(!cockpit.workflowRuns[0].summary_only);
});

test('a background provider check cannot re-add a removed provider or override a newer connection', async t => {
  const held = heldResponse();
  const provider = { id: 'custom', models: [], health: { reachable: true }, transport: 'openai_compat' };
  cockpit.hydrateProviders([provider]);
  t.mock.method(transport, 'providerSnapshot', () => held.promise);
  t.mock.method(transport, 'removeProvider', async () => {});
  const checking = cockpit.refreshProviderSnapshot(cockpit.snapshotEpoch, false);
  await cockpit.removeProvider(provider.id);
  held.resolve([provider]);
  await checking;
  assert.equal(cockpit.getProvider(provider.id), undefined);
  await cockpit.refreshProviderSnapshot(cockpit.snapshotEpoch - 1, false);
  assert.equal(cockpit.getProvider(provider.id), undefined);
});

test('a same-step review keeps its draft mounted and cannot approve while its revision is unverified', async t => {
  cockpit.workflowRuns = [{ ...run, revision: 2 }];
  const snapshot = new Map([[run.id, cockpit.workflowRuns[0]]]);
  const { steps, definition_json, ...summary } = run;
  cockpit.mergeSummaries([{ ...summary, revision: 3 }], snapshot);
  const checking = cockpit.workflowRuns[0];
  assert.equal(checking.summary_only, true);
  assert.equal(activeGate(checking)?.id, gate.id);
  const submit = t.mock.method(transport, 'decideGate', async () => { throw new Error('Should not submit'); });
  await cockpit.decideWorkflowGate(run.id, gate.id, 1, { action: 'approve' });
  assert.equal(submit.mock.callCount(), 0);
});
