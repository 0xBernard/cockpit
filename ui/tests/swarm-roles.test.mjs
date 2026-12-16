import test from 'node:test';
import assert from 'node:assert/strict';
import { server } from './workflow-test-env.mjs';

const { swarmOptions, toggleRole } = await server.ssrLoadModule('/src/lib/utils/swarmRoles.ts');

test('role selections preserve read-only and never edit flags inside a task', () => {
  const original = '/swarm --read-only Explain --worker Dev';
  const worker = toggleRole(original, 'worker', 'Dev');
  assert.equal(worker, '/swarm --worker Dev --read-only Explain --worker Dev');
  const both = toggleRole(worker, 'verifier', 'QA "Red"');
  const options = swarmOptions(both);
  assert.deepEqual(options.entries.map(e=>[e.stage,e.name]), [['verifier','QA "Red"'],['worker','Dev']]);
  assert.equal(options.task, 'Explain --worker Dev');
  assert.equal(toggleRole(toggleRole(both,'worker','Dev'),'verifier','QA "Red"'), original);
});

test('foreground and background selections support multiple roles and the driver', () => {
  const command = toggleRole(toggleRole('/swarm', 'worker', 'Code Writer'), 'worker', '@driver');
  assert.equal(command, '/swarm --worker @driver --worker "Code Writer" ');
  assert.equal(swarmOptions(command).task, '');
  assert.equal(swarmOptions(command+'--read-only -- --worker literal').entries.length, 2);
  assert.equal(toggleRole('/swarm --verifier QA --verifier QA inspect','verifier','QA'),'/swarm inspect');
});
