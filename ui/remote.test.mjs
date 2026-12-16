import test from 'node:test';
import assert from 'node:assert/strict';
import { setTimeout as wait } from 'node:timers/promises';
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';

test('offline start, network switch and server resync never replay a turn', {timeout: 15000}, async t => {
  const root = fileURLToPath(new URL('.', import.meta.url));
  const server = await createServer({
    configFile: false, root, server: {middlewareMode:true, hmr:false, watch:null, ws:false},
    resolve: {alias: {'$lib': fileURLToPath(new URL('./src/lib',import.meta.url))}},
    optimizeDeps: {noDiscovery:true}
  });
  t.after(() => server.close());
  const {CockpitTransport} = await server.ssrLoadModule('/src/lib/transport/client.ts');
  const client = new CockpitTransport();
  client.isDesktop = true;
  client.getConnection = async () => ({base_url:'https://dev.example.test',mode:'remote',token:'fixture'});
  let requests = 0;
  const statuses = [];
  let syncs = 0;
  let push, lastSignal;
  t.mock.method(globalThis,'fetch',async (url,options) => {
    assert.equal(options.method,'GET');
    assert.equal(url,'https://dev.example.test/api/events');
    assert.equal(options.redirect,'error');
    assert.equal(options.headers.Authorization,'Bearer fixture');
    if (++requests === 1) throw new Error('offline');
    lastSignal = options.signal;
    return new Response(new ReadableStream({
      start(controller) {
        push = text => controller.enqueue(new TextEncoder().encode(text));
        options.signal.addEventListener('abort',() => controller.error(new Error('closed')),{once:true});
      }
    }),{headers:{'content-type':'text/event-stream'}});
  });
  const until = async predicate => {
    for (let i=0;i<300;i++) { if (predicate()) return; await wait(10); }
    assert.fail(JSON.stringify({requests,statuses,syncs}));
  };
  const stopStatus = client.subscribeConnectionStatus(s => statuses.push(s));
  const stopSync = client.subscribeResync(() => syncs++);
  t.after(() => { stopStatus(); stopSync(); });
  await until(() => syncs === 1);
  assert.deepEqual(statuses,['reconnecting','connected']);
  push(': keepalive\n\nevent: resync_required\ndata: {}\n\n');
  await until(() => syncs === 2);
  client.reconnect();
  await until(() => syncs === 3);
  assert.equal(requests,3);
  assert.equal(statuses.at(-1),'connected');
  stopStatus(); stopSync();
  assert.equal(lastSignal.aborted, true);
});
