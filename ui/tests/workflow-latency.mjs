// Optional production-build smoke test. Make Playwright available on NODE_PATH,
// then run npm run build && node tests/workflow-latency.mjs [samples] [build].
import { createRequire } from 'node:module';
import { resolve, sep } from 'node:path';
import assert from 'node:assert/strict';
const { chromium } = createRequire(import.meta.url)('playwright');
const count = Number(process.argv[2] || 20);
const build = resolve(process.argv[3] || 'build');
const origin = 'http://cockpit.test';

function installFixture() {
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = {
    invoke: async command => command === 'get_daemon_connection'
      ? { base_url: location.origin, mode: 'local_attached', label: 'fixture', token: 'fixture' } : null
  };
  localStorage.setItem('cockpit.setup.v1', '1');
  const start = Date.now();
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const runs = Array.from({ length: 1000 }, (_, i) => {
    const time = new Date(start - i * 1000).toISOString();
    return {
      id: 'run-' + i, session_id: 'session-' + i, workspace_id: 'work-' + i % 8,
      workflow_id: 'example', workflow_title: 'Example task ' + i, revision: 1,
      current_step_id: 'review', current_step_idx: 8, updated_at: time, created_at: time,
      status: i < 200 ? 'running' : 'completed', completed_at: i < 200 ? null : time
    };
  });
  const steps = Array.from({ length: 8 }, (_, i) => ({
    step_id: 'test-' + i, id: 'attempt-' + i, step_title: 'Test ' + i, step_idx: i,
    step_kind: 'check', status: 'completed', attempt: 1, check_stdout: 'x'.repeat(1024)
  }));
  const definition = JSON.stringify({ description: 'x'.repeat(4096), steps: [
    ...steps.map(step => ({ id: step.step_id, kind: 'check', title: step.step_title })),
    { id: 'review', title: 'Review', kind: 'gate' }
  ] });
  function full(row) {
    return { ...row, user_goal: 'Verify the local change', definition_json: definition,
      steps: [...steps, {
        id: 'decision', step_id: 'review', step_kind: 'gate', step_idx: 8, status: row.status,
        gate_form: 'edit_text', gate_revision: 1, attempt: 1,
        gate_payload_json: JSON.stringify({ drafts: [{ id: 'test', text: 'Please verify' }] })
      }] };
  }
  const summaries = (active, offset = 0) => {
    const rows = active ? runs.filter(run => run.status === 'running' || run.status === 'awaiting_decision') : runs;
    return { runs: rows.slice(offset, offset + 100), next_cursor: rows.length > offset + 100 ? String(offset + 100) : null };
  };
  let stream;
  function emit(name, data) {
    stream.enqueue(new TextEncoder().encode(`event: ${name}\ndata: ${JSON.stringify(data)}\n\n`));
  }
  const fixture = window.fixture = {
    probePending: false, streams: 0, details: 0, aborts: 0,
    review() {
      Object.assign(runs[1], { status: 'awaiting_decision', revision: 2 });
      emit('workflow_event', { type: 'run_updated', run: full(runs[1]) });
    },
    lag() {
      Object.assign(runs[1], { workflow_title: 'Resynced', revision: 3 });
      emit('resync_required', {});
    }
  };
  const originalFetch = window.fetch;
  window.fetch = async (url, opts) => {
    const { pathname, searchParams } = new URL(url, location.href);
    if (!pathname.startsWith('/api/')) return originalFetch(url, opts);
    if (pathname === '/api/events') {
      fixture.streams++;
      fixture.attached = performance.now();
      return new Response(new ReadableStream({ start(controller) {
        stream = controller;
        opts.signal.addEventListener('abort', () => controller.close(), { once: true });
      }}), { headers: { 'Content-Type': 'text/event-stream' } });
    }
    if (pathname === '/api/capabilities') return Response.json({ capabilities: { model_policy_v1: true } });
    if (pathname === '/api/bootstrap') {
      if (!searchParams.has('compact')) throw new Error('Full history requested');
      return Response.json({
        active_runs: summaries(true), usage_events: [], quotas: [], workflow_runs: [], workspaces: [],
        providers: [{ id: 'codex', enabled: true, transport: 'codex_cli', health_stale: true,
          health: { reachable: true, authenticated: true }, models_stale: true, models: [] }],
        sessions: [{ id: 'session-0', title: 'Example', mode: 'chat', status: 'idle', messages: [], bindings: [] }]
      });
    }
    if (pathname === '/api/bootstrap/providers') {
      fixture.probePending = true;
      await delay(10000);
      fixture.probePending = false;
      return Response.json([]);
    }
    if (pathname === '/api/run-summaries') {
      const active = searchParams.has('active');
      if (active) await delay(1200);
      return Response.json(summaries(active, Number(searchParams.get('cursor'))));
    }
    if (pathname === '/api/runs/run-0/abort') {
      fixture.aborts++;
      Object.assign(runs[0], { status: 'aborted', revision: 2, completed_at: new Date().toISOString() });
      // Drop the completion event and hold the response across an SSE reconnect.
      await new Promise(resolve => { fixture.acknowledge = resolve; });
      return Response.json(full(runs[0]));
    }
    if (pathname.startsWith('/api/runs/')) {
      fixture.details++;
      const row = full(runs[Number(pathname.split('-').at(-1))]);
      if (row.status === 'running') await delay(800);
      return Response.json(row);
    }
    return Response.json([]);
  };
}

async function exercise() {
  const timings = {};
  const find = selector => document.querySelector(selector);
  const button = text => [...document.querySelectorAll('button')].find(b => b.textContent.trim() === text);
  const until = async (key, predicate, start = performance.now()) => {
    do {
      await new Promise(requestAnimationFrame);
      if (predicate()) {
        timings[key] = performance.now() - start;
        return;
      }
    } while (performance.now() - start < 6000);
    throw new Error(key + ' timed out. ' + document.body.innerText.slice(0, 600));
  };
  await until('startup', () => find('[aria-label="Workflow status"]') && button('View run'), 0);
  let start = performance.now();
  button('View run').click();
  await until('navigation', () => find('.history-row'), start);
  if (button('Abort')) timings.abortAvailable = timings.navigation;
  else await until('abortAvailable', () => button('Abort'), start);
  start = performance.now();
  button('Abort').click();
  await until('confirmation', () => find('dialog[open]'), start);
  start = performance.now();
  button('Abort run').click();
  await until('pending', () => button('Abort')?.disabled && fixture.aborts === 1, start);
  start = performance.now();
  dispatchEvent(new Event('online'));
  await until('reconnect', () => fixture.streams > 1 && find('.detail [data-state="aborted"]'), start);
  timings.afterAttach = performance.now() - fixture.attached;
  fixture.acknowledge();
  start = performance.now();
  fixture.review();
  await until('event', () => [...document.querySelectorAll('.history-row')].some(r => r.textContent.includes('Needs review')), start);
  start = performance.now();
  find('.history-row').click();
  await until('review', () => find('#gate-draft-decision-test'), start);
  const draft = find('#gate-draft-decision-test');
  draft.focus();
  draft.value = 'Keep my notes';
  draft.dispatchEvent(new Event('input', { bubbles: true }));
  start = performance.now();
  fixture.lag();
  await until('lagRecovery', () => find('.detail h2')?.textContent === 'Resynced', start);
  const preserved = document.activeElement === draft && draft.value === 'Keep my notes';
  if (fixture.aborts !== 1 || !fixture.probePending || fixture.details >= 10) throw new Error('Unexpected request pattern');
  return { timings, preserved };
}

const browser = await chromium.launch({ channel: 'chrome', headless: true });
const samples = [];
let lostDrafts = 0;
try {
  for (let i = 0; i < count; i++) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
    const errors = [];
    page.on('pageerror', error => { errors.push(error.message); console.error(error.message); });
    await page.route('**/*', route => {
      const url = new URL(route.request().url());
      const file = resolve(build, '.' + (url.pathname === '/' ? '/index.html' : url.pathname));
      return url.origin === origin && file.startsWith(build + sep)
        ? route.fulfill({ path: file }) : route.abort();
    });
    await page.addInitScript(installFixture);
    await page.goto(origin);
    const { timings, preserved } = await page.evaluate(exercise);
    if (!preserved) lostDrafts++;
    samples.push(timings);
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log(browser.version(), count, 'samples in ms');
  console.table(Object.fromEntries(Object.keys(samples[0]).map(key => {
    const values = samples.map(s => s[key]).sort((a, b) => a - b);
    const p = fraction => Math.round(values[Math.ceil(fraction * count) - 1]);
    return [key, { p50: p(.5), p95: p(.95), max: p(1) }];
  })));
  assert.equal(lostDrafts, 0, 'Samples losing the review draft or keyboard focus');
} finally {
  await browser.close();
}
