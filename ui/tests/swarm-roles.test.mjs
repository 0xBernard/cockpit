import test from 'node:test';
import assert from 'node:assert/strict';
import { server } from './workflow-test-env.mjs';

const {
  swarmOptions,
  toggleRole,
  setSwarmFlag,
  setSwarmRequireStatus,
  setSwarmValueOption
} = await server.ssrLoadModule('/src/lib/utils/swarmRoles.ts');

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

test('coordinator, independent review, permission-profile, max-depth, and milestone options parse cleanly', () => {
  let cmd = '/swarm --worker Dev Build feature';
  cmd = toggleRole(cmd, 'coordinator', 'Lead');
  assert.equal(swarmOptions(cmd).entries.find((e) => e.stage === 'coordinator')?.name, 'Lead');
  // Switching coordinator replaces the previous coordinator rather than duplicating it.
  cmd = toggleRole(cmd, 'coordinator', 'Architect');
  const coords = swarmOptions(cmd).entries.filter((e) => e.stage === 'coordinator');
  assert.equal(coords.length, 1);
  assert.equal(coords[0].name, 'Architect');

  cmd = setSwarmFlag(cmd, 'independent-review', true);
  cmd = setSwarmValueOption(cmd, 'permission-profile', 'read_only');
  cmd = setSwarmValueOption(cmd, 'max-depth', '3');
  cmd = setSwarmValueOption(cmd, 'milestone', 'ms-1');

  const parsed = swarmOptions(cmd);
  assert.equal(parsed.flags.independentReview, true);
  assert.equal(parsed.flags.permissionProfile, 'read_only');
  assert.equal(parsed.flags.maxDepth, 3);
  assert.equal(parsed.flags.milestone, 'ms-1');
  assert.equal(parsed.task, 'Build feature');
});

test('max-tool-rounds, on-tool-limit, and require-status / no-require-status options parse and format cleanly', () => {
  let cmd = '/swarm --worker Dev Run bounded task --max-tool-rounds 99';
  cmd = setSwarmValueOption(cmd, 'max-tool-rounds', '12');
  cmd = setSwarmValueOption(cmd, 'on-tool-limit', 'final_synthesis');
  cmd = setSwarmRequireStatus(cmd, true);

  let parsed = swarmOptions(cmd);
  assert.equal(parsed.flags.maxToolRounds, 12);
  assert.equal(parsed.flags.onToolLimit, 'final_synthesis');
  assert.equal(parsed.flags.requireStatus, true);
  assert.equal(parsed.task, 'Run bounded task --max-tool-rounds 99');

  // Switching to --no-require-status replaces --require-status cleanly
  cmd = setSwarmRequireStatus(cmd, false);
  cmd = setSwarmValueOption(cmd, 'on-tool-limit', 'fail');
  parsed = swarmOptions(cmd);
  assert.equal(parsed.flags.requireStatus, false);
  assert.equal(parsed.flags.onToolLimit, 'fail');
  assert.ok(!cmd.slice(0, cmd.indexOf('Run bounded task')).includes('--require-status'));

  // Clearing require-status removes both flags
  cmd = setSwarmRequireStatus(cmd, null);
  assert.equal(swarmOptions(cmd).flags.requireStatus, null);
});
