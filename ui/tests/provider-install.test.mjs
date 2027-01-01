import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { createServer } from 'vite';

test('CLI setup installs missing local tools once and refreshes health', async t => {
  const server = await createServer({
    root: fileURLToPath(new URL('../', import.meta.url)),
    configFile: false,
    plugins: [svelte()],
    resolve: { alias: { $lib: fileURLToPath(new URL('../src/lib', import.meta.url)) } },
    server: { middlewareMode: true, hmr: false, watch: null, ws: false },
    optimizeDeps: { noDiscovery: true, exclude: ['svelte'] }
  });
  t.after(() => server.close());
  const { cockpit } = await server.ssrLoadModule('/src/lib/stores/cockpit.svelte.ts');
  const calls = [];
  const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'Windows NT' } });
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => {
    delete globalThis.window;
    if (original) Object.defineProperty(globalThis, 'navigator', original);
    else delete globalThis.navigator;
  });
  cockpit.isDesktop = true;
  cockpit.liveProviderIds = ['gemini', 'codex'];
  cockpit.checkProviderHealth = async id => calls.push(['check', id]);
  const p = { id: 'gemini', enabled: true, transport: 'agy_acp', binary: 'agy',
    health: { reachable: false, message: "agy binary not found at 'agy'." } };
  cockpit.daemonMode = 'remote';
  await cockpit.installCli(p);
  cockpit.daemonMode = 'local_spawned';
  cockpit.liveProviderIds.push('legacy');
  const retired = { ...p, id: 'legacy', transport: 'claude_cli', binary: 'claude',
    health: { reachable: false, message: 'Binary not found: claude' } };
  for (const mode of ['local_attached', 'local_spawned']) {
    cockpit.daemonMode = mode;
    await cockpit.installCli(retired);
    await cockpit.loginCli({ ...retired, health: { reachable: true, authenticated: false } });
  }
  await cockpit.installCli({ ...p, binary: 'custom.exe' });
  await cockpit.installCli({ ...p, health: { reachable: false, message: 'ACP timeout' } });
  await cockpit.installCli({ ...p, health: { reachable: true, authenticated: false } });
  assert.deepEqual(calls, []);
  await Promise.all([cockpit.installCli(p), cockpit.installCli(p)]);
  assert.deepEqual(calls, [['install_cli', { transport: 'agy_acp' }], ['check', 'gemini']]);
  assert.equal(cockpit.installingProviderId, null);
  const signedOut = { ...p, health: { reachable: true, authenticated: false } };
  cockpit.daemonMode = 'remote';
  await cockpit.loginCli(signedOut);
  cockpit.daemonMode = 'local_attached';
  await cockpit.loginCli({ ...signedOut, binary: 'custom.exe' });
  assert.equal(calls.length, 2);
  await cockpit.loginCli(signedOut);
  assert.deepEqual(calls.slice(2), [['login_cli', { transport: 'agy_acp' }], ['check', 'gemini']]);
  cockpit.liveProviderIds.push('ollama');
  const ollama = { id: 'ollama', enabled: true, transport: 'openai_compat',
    base_url: 'http://localhost:11434/v1', health: { reachable: false } };
  assert.equal(cockpit.canInstallCli(ollama), true);
  assert.equal(cockpit.canInstallCli({ ...ollama, base_url: 'https://remote/v1' }), false);
  assert.equal(cockpit.canLoginCli(ollama), false);
  const codex = { ...p, id: 'codex', binary: 'codex', transport: 'codex_cli',
    health: { reachable: false, message: 'Binary not found: codex' } };
  globalThis.window.__TAURI_INTERNALS__.invoke = async () => { throw new Error('cancelled'); };
  await assert.rejects(cockpit.installCli(codex), /cancelled/);
  assert.equal(cockpit.installingProviderId, null);
});
