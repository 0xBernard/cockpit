import assert from 'node:assert/strict';
import test from 'node:test';
import { server } from './workflow-test-env.mjs';

const { isCloudProfile, changeKey } = await server.ssrLoadModule('/src/lib/components/cloudProfiles.ts');
const profile = () => ({
  id: 'ollama-cloud', transport: 'openai_compat', is_builtin: true,
  base_url: 'https://ollama.com/v1', enabled: false,
  api_key_file: 'legacy.key', health: { reachable: false }, models: []
});
function setup() {
  const p = profile();
  const calls = [];
  const native = async (action) => { calls.push(action); return { saved: true, legacy: false }; };
  const config = async (id, patch) => {
    assert.equal(id, p.id);
    assert.deepEqual(patch, { enabled: true, api_key_file: '', api_key_env: '', model_catalog: [] });
    calls.push('settings');
  };
  const refresh = async () => {
    calls.push('refresh');
    p.health = { reachable: true, authenticated: true };
    p.models = [{ model_id: 'example' }];
  };
  return { p, calls, native, config, refresh };
}

test('only built-in profiles with known destinations can receive saved credentials', async () => {
  const { p, native, calls } = setup();
  assert.ok(isCloudProfile(p));
  assert.ok(isCloudProfile({ ...p, id: 'opencode-go', base_url: 'https://opencode.ai/inference/go/v1' }));
  for (const patch of [{ id: 'copy' }, { transport: 'opencode_cli' }, { is_builtin: false },
    { base_url: 'https://ollama.com.attacker.invalid/v1' }, { base_url: 'http://ollama.com/v1' }]) {
    await assert.rejects(changeKey({ ...p, ...patch }, 'connect', 'dummy', native), /Unknown cloud/);
  }
  assert.deepEqual(calls, []);
});

test('pasted values reach only the native credential command', async () => {
  const { p, config, refresh } = setup();
  const dummy = 'only-for-this-test';
  await changeKey(p, 'connect', dummy, async (action, key) => {
    assert.equal(action, 'connect');
    assert.equal(key, dummy);
  }, config, refresh);
  assert.ok(!JSON.stringify(p).includes(dummy));
  assert.equal(p.api_key_file, undefined);
});

test('a rejected key leaves the existing profile intact', async () => {
  const { p, config, refresh, calls } = setup();
  await assert.rejects(changeKey(p, 'connect', 'test', async () => { throw new Error('Rejected'); }, config, refresh));
  assert.deepEqual(p, profile());
  assert.deepEqual(calls, []);
});

test('import removes the source only after activation and authenticated model discovery', async () => {
  const { p, config, refresh, calls, native } = setup();
  await changeKey(p, 'import', null, native, config, refresh);
  assert.deepEqual(calls, ['import', 'settings', 'refresh', 'finish_import']);
});

test('import keeps the source if config or health checks fail', async () => {
  for (const failure of ['config', 'network', 'auth', 'empty']) {
    const { p, config, refresh, calls, native } = setup();
    const fail = async () => { throw new Error('unavailable'); };
    await assert.rejects(changeKey(p, 'import', null, native, failure === 'config' ? fail : config, async () => {
      await refresh();
      if (failure === 'network') await fail();
      if (failure === 'auth') p.health.authenticated = false;
      if (failure === 'empty') p.models = [];
    }));
    assert.ok(!calls.includes('finish_import'));
  }
});

test('forget clears the model list and disables a connected provider', async () => {
  const { p, calls, native, refresh } = setup();
  await refresh();
  p.enabled = true;
  await changeKey(p, 'forget', null, native, async (_, patch) => assert.equal(patch.enabled, false), refresh);
  assert.deepEqual(calls, ['refresh', 'forget']);
  assert.equal(p.enabled, false);
  assert.equal(p.health.reachable, false);
  assert.deepEqual(p.models, []);
});
