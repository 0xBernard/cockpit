import assert from 'node:assert/strict';
import { test } from 'node:test';
import { server } from './workflow-test-env.mjs';

const { DesktopUpdates, updates } = await server.ssrLoadModule('/src/lib/stores/updates.svelte.ts');
const { render } = await server.ssrLoadModule('svelte/server');
const { default: Button } = await server.ssrLoadModule('/src/lib/components/UpdateButton.svelte');
const { default: Settings } = await server.ssrLoadModule('/src/lib/components/Updates.svelte');

test('only a newer release adds the button and enables the existing restart flow', t => {
  t.after(() => { updates.available = null; });
  const button = () => render(Button).body;
  const settings = hasDraft => render(Settings, { props: { hasDraft } }).body;
  assert.doesNotMatch(button(), /<button/);
  assert.match(settings(false), /Check for updates/);
  updates.available = '0.1.25';
  assert.match(button(), /Update available/);
  assert.match(button(), /v0\.1\.25/);
  assert.match(settings(false), /Install and restart/);
  assert.match(settings(true), /Unsaved draft/);
  assert.match(settings(true), /<button[^>]*disabled/);
  updates.available = null;
  assert.doesNotMatch(button(), /<button/);
});

test('errors preserve the last known version and a successful empty check clears it', async () => {
  const next = ['0.1.20', new Error('offline'), '0.1.21', null];
  const releases = new DesktopUpdates(async () => {
    const result = next.shift();
    if (result instanceof Error) throw result;
    return result;
  });
  await releases.check();
  await assert.rejects(releases.check(), /offline/);
  assert.equal(releases.available, '0.1.20');
  assert.equal(releases.checking, false);
  await releases.check();
  assert.equal(releases.available, '0.1.21');
  await releases.check();
  assert.equal(releases.available, null);
});

test('automatic checks respect visibility, cooldown, in-flight work and teardown', async t => {
  const win = new EventTarget();
  const doc = Object.assign(new EventTarget(), { hidden: false });
  let tick, cleared = false, calls = 0, now = 0;
  win.setInterval = fn => { tick = fn; return 42; };
  win.clearInterval = id => { assert.equal(id, 42); cleared = true; };
  globalThis.window = win;
  globalThis.document = doc;
  t.after(() => { delete globalThis.window; delete globalThis.document; });
  t.mock.method(Date, 'now', () => now);
  const releases = new DesktopUpdates(async () => {
    if (++calls === 1) throw Error('offline');
    return '0.1.24';
  });
  const stop = releases.watch();
  await Promise.resolve();
  assert.equal(calls, 1);
  win.dispatchEvent(new Event('online'));
  await releases.check();
  assert.equal(calls, 2);
  assert.equal(releases.available, '0.1.24');
  win.dispatchEvent(new Event('focus'));
  assert.equal(calls, 2);
  now += 15 * 60_000;
  doc.hidden = true;
  tick();
  assert.equal(calls, 2);
  doc.hidden = false;
  doc.dispatchEvent(new Event('visibilitychange'));
  await Promise.resolve();
  assert.equal(calls, 3);
  now += 15 * 60_000;
  releases.installing = true;
  tick();
  assert.equal(calls, 3);
  releases.installing = false;
  tick();
  await Promise.resolve();
  assert.equal(calls, 4);
  stop();
  assert.ok(cleared);
  now += 15 * 60_000;
  win.dispatchEvent(new Event('focus'));
  doc.dispatchEvent(new Event('visibilitychange'));
  assert.equal(calls, 4);
});
