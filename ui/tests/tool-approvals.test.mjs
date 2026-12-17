import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cockpit, transport } from './workflow-test-env.mjs';

test('answers target the originating chat and stale snapshots cannot restore a resolved prompt', async () => {
  const request = { session_id: 'a', id: 'one', action: { title: 'Run' }, can_remember: true };
  const next = { ...request, session_id: 'b', id: 'two' };
  cockpit.activeSessionId = 'b';
  cockpit.toolApprovals = [request, next];
  let finish;
  transport.pendingApprovals = () => new Promise(resolve => { finish = resolve; });
  const slow = cockpit.refreshApprovals();
  const calls = [];
  transport.answerApproval = async (p, choice) => calls.push([p.session_id, p.id, choice]);
  transport.pendingApprovals = async () => [next];
  await cockpit.answerApproval(request, 'once');
  finish([request, next]);
  await slow;
  assert.deepEqual(calls, [['a', 'one', 'once']]);
  assert.deepEqual(cockpit.toolApprovals.map(p => p.id), ['two']);
});

test('a failed submission leaves a pending request available for retry', async () => {
  const request = { session_id: 'a', id: 'three', action: {}, can_remember: true };
  const errors = [];
  cockpit.pushToast = msg => errors.push(msg);
  transport.pendingApprovals = async () => [request];
  transport.answerApproval = async () => { throw Error('Offline'); };
  await cockpit.answerApproval(request, 'always');
  assert.match(errors[0], /Offline/);
  assert.equal(cockpit.toolApprovals[0].id, request.id);
});
