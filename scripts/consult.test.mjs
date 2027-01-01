// Run after cargo build -p cockpitd. Only loopback requests, no provider credentials.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, writeFile, readFile, access, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

test('bridge preflights all targets and rejects workers without model policy before sending', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'cockpit-policy-'));
  const requests = [];
  const worker = createServer((req, res) => {
    requests.push([req.method, req.url]);
    res.end(JSON.stringify({ capabilities: {} }));
  });
  worker.listen(0, '127.0.0.1');
  await once(worker, 'listening');
  t.after(async () => {
    worker.close();
    await rm(dir, { recursive: true, force: true });
  });
  await writeFile(join(dir, 'daemon.json'), JSON.stringify({ base_url: 'http://127.0.0.1:' + worker.address().port }));
  async function ask(second, expected) {
    const child = spawn(process.execPath, ['scripts/consult.mjs', '--ask', 'a=mock:first', 'b=' + second], {
      env: { ...process.env, COCKPIT_DATA_DIR: dir, COCKPIT_DAEMON_TOKEN: 'fixture', COCKPIT_CONSULT: '' }
    });
    let error = '';
    child.stderr.on('data', chunk => { error += chunk; });
    child.stdin.end('Check');
    assert.notEqual((await once(child, 'close'))[0], 0);
    assert.match(error, expected);
  }
  for (const target of ['opencode:vendor/haiku', 'gemini:claude-opus-5-5', 'workClaude:fake', 'mock:vendor/auto']) {
    await ask(target, /supported provider/);
  }
  assert.deepEqual(requests, []);
  await ask('mock:second', /Update the worker/);
  assert.deepEqual(requests, [['GET', '/api/capabilities']]);
});

test('MCP to cockpitd to parallel OpenAI-compatible models', { timeout: 60000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'cockpit-bridge-'));
  const requests = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const part of req) chunks.push(part);
    const body = JSON.parse(Buffer.concat(chunks).toString());
    requests.push(body);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    const delta = { content: 'from ' + body.model + ' ' + body.messages.at(-1).content.slice(-9) };
    res.end('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: 'stop' }] }) + '\n\ndata: [DONE]\n\n');
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const config = join(dir, 'config.toml');
  await writeFile(config, '[providers.mock]\nenabled=true\ntransport="openai_compat"\nbase_url="http://127.0.0.1:' + server.address().port + '/v1"\n');
  if (process.platform !== 'win32') {
    const fake = join(dir,'agy.mjs');
    await writeFile(fake,await readFile('scripts/fixture-agy.mjs'),{mode:0o700});
    await writeFile(config,'\n[providers.testagy]\nenabled=true\ntransport="agy_acp"\nbinary='+JSON.stringify(fake)+'\n',{flag:'a'});
  }
  const env = { ...process.env, COCKPIT_DATA_DIR: dir, COCKPIT_DAEMON_TOKEN: '', COCKPIT_DRIVER_SESSION_ID: '' };
  const daemon = spawn('target/debug/cockpitd', ['--bind', '127.0.0.1:0', '--config', config],
    { env, stdio: ['ignore', 'ignore', 'inherit'] });
  t.after(async () => {
    server.close();
    if (daemon.exitCode === null && daemon.kill()) await once(daemon, 'exit');
    await rm(dir, { recursive: true, force: true, maxRetries: 3 });
  });
  for (let i = 0; i < 100; i++) {
    if (await access(join(dir, 'daemon.json')).then(() => true, () => false)) break;
    await delay(40);
  }
  const bridge = spawn(process.execPath, ['scripts/consult.mjs', '--mcp', 'a=mock:first', 'b=mock:second'],
    { env, stdio: ['pipe', 'pipe', 'inherit'] });
  t.after(() => bridge.kill());
  const lines = createInterface({ input: bridge.stdout })[Symbol.asyncIterator]();
  let id = 0;
  async function rpc(method, params) {
    bridge.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n');
    const data = JSON.parse((await lines.next()).value);
    assert.equal(data.id, id);
    return data.result;
  }
  assert.ok((await rpc('initialize', {})).capabilities.tools);
  assert.equal((await rpc('tools/list')).tools[0].name, 'consult_models');
  const ask = targets => rpc('tools/call', { name: 'consult_models', arguments: { targets, prompt: 'review' } });
  assert.ok((await ask(['unlisted'])).isError);
  assert.ok((await ask(['a', 'a'])).isError);
  assert.equal(requests.length, 0);
  const result = await ask(['a', 'b']);
  assert.equal(result.isError, false, result.content[0].text);
  const initial = JSON.parse(result.content[0].text);
  assert.deepEqual(initial.map(({ target, answer }) => ({ target, answer })), [
    { target: 'a', answer: 'from first review' }, { target: 'b', answer: 'from second review' }
  ]);
  assert.equal(requests.length, 2);
  for (const body of requests) {
    assert.equal(body.messages.at(-1).content, 'review');
    assert.ok(!body.tools?.length);
  }
  const follow = async options => {
    const reply = await rpc('tools/call', { name: 'consult_models', arguments: {
      targets: ['a'], prompt: 'follow up', thread: initial[0].thread, ...options
    } });
    assert.equal(reply.isError, false, reply.content[0].text);
    return JSON.parse(reply.content[0].text)[0];
  };
  const preview = await follow({ preview: true });
  assert.equal(preview.decision.action, 'resume');
  assert.equal(preview.decision.forecast.hit_percent, null);
  assert.equal(requests.length, 2);
  const next = await follow({});
  assert.equal(next.session_id, initial[0].session_id);
  assert.equal(next.actual.resumed, true);
  assert.equal(next.answer, 'from first follow up');
  assert.deepEqual(requests.at(-1).messages.slice(-3).map(m => m.content), ['review', 'from first review', 'follow up']);
  const separate = await follow({ agent: 'critic' });
  assert.notEqual(separate.session_id, next.session_id);
  const compact = await follow({ session_policy: 'compact' });
  assert.notEqual(compact.session_id, next.session_id);
  assert.match(requests.at(-1).messages.at(-1).content, /from first/);
  const fresh = await follow({ session_policy: 'fresh' });
  assert.notEqual(fresh.session_id, compact.session_id);
  assert.equal(requests.at(-1).messages.at(-1).content, 'follow up');
  assert.equal((await follow({ session_policy: 'resume' })).session_id, fresh.session_id);

  const {base_url} = JSON.parse(await readFile(join(dir,'daemon.json'),'utf8'));
  const token = (await readFile(join(dir,'daemon.token'),'utf8')).trim();
  async function api(path, body, expected = 200) {
    const response = await fetch(base_url + '/api/' + path, {
      method: body ? 'POST' : 'GET', body: JSON.stringify(body),
      headers: {Authorization:'Bearer ' + token,'Content-Type':'application/json'}
    });
    const data = await response.json();
    assert.equal(response.status, expected, JSON.stringify(data.error));
    return data;
  }
  const driver = await api('sessions',{mode:'chat',title:'Driver'},201);
  const path = 'sessions/' + driver.id;
  const start = requests.length;
  await api(path + '/wiki',{action:'save',title:'Preferences',body:'Use metric units',pinned:true});
  const role = {name:'reviewer',provider:'mock',model:'second',instructions:'Check the assumptions'};
  await api(path + '/board',{action:'role',role});
  await api(path + '/board',{action:'note',prompt:'Review sketch'});
  const task = {driver_id:driver.id,agent:role.name,provider_id:'mock',model_id:'second',user_text:'Review sketch'};
  await api('consult',{...task,model_id:'first'},409);
  assert.equal(requests.length,start);
  const reply = await api('consult',task);
  assert.equal(requests.at(-1).model,'second');
  assert.match(requests.at(-1).messages.at(-1).content,/Use metric units/);
  assert.match(requests.at(-1).messages.at(-1).content,/Check the assumptions/);
  assert.equal(reply.session.messages[0].content_md,task.user_text);
  const board = await api(path + '/board');
  assert.equal(board.cards.length,2);
  const resultCard = board.cards.find(c=>c.status==='done');
  assert.equal(resultCard.agent,role.name);
  assert.equal(resultCard.answer,reply.session.messages.at(-1).content_md);
  await api(path + '/wiki',{action:'settings',enabled:true,advisers:false});
  const privateReply = await api('consult',task);
  assert.notEqual(privateReply.session_id,reply.session_id);
  assert.doesNotMatch(JSON.stringify(requests.at(-1).messages),/Use metric units/);
  await api(path + '/turns',{mode:'chat',provider_id:'mock',model_id:'first',user_text:'test driver'});
  for (let i=0;i<100 && requests.length<start+3;i++) await delay(40);
  assert.equal(requests.length,start+3);
  const last = requests.at(-1).messages.at(-1).content;
  assert.match(last,/Use metric units/);
  assert.match(last,/Check the assumptions/);
  assert.equal(requests.at(-1).model,'first');
  const saved = await api(path+'/board',{action:'save_artifact',id:resultCard.id,title:'Review'});
  assert.equal(saved.artifacts[0].agent,'reviewer');
  assert.equal(await api(path+'/board/artifacts/'+resultCard.id),resultCard.answer);
  // A pinned reference stays at v1 while a different role iterates on a deliverable.
  const author = {name:'author',provider:'mock',model:'first',instructions:'Write a proposal'};
  await api(path + '/board',{action:'role',role:author});
  const plan=(body,status)=>api(path+'/board/plan',body,status);
  const snapshot=(id,v)=>api(path+'/board/artifacts/'+id+'/'+v);
  const pending={op:'save',revision:0,role:'author',title:'Draft',brief:'Write it',depends:[]};
  const upstream=(await plan(pending)).tasks[0];
  const downstream=(await plan({...pending,role:'reviewer',title:'Review',brief:'Verify',depends:[upstream.id],
    input:{id:resultCard.id,version:1}})).tasks.find(t=>t.role==='reviewer');
  const ref=t=>({id:t.id,revision:t.revision});
  const sendJob=(t,expected,version=0,feedback=null)=>({op:'send',...ref(t),expected,version,feedback});
  const waitTask=async id=>{
    for(let i=0;i<125;i++){
      const task=(await api(path+'/board')).tasks.find(t=>t.id===id);
      if(task.status!=='running'){assert.equal(task.status,'review',task.error);return task}
      await delay(40);
    }
    assert.fail('Plan task did not finish');
  };
  const count=requests.length;
  await plan({...pending,...ref(upstream),depends:[downstream.id]},409);
  await plan(sendJob(downstream,role),409);
  await plan({op:'delete',...ref(upstream)},409);
  assert.equal(requests.length,count);
  await plan({op:'revise',id:resultCard.id,version:1,body:'Do not hand off v2'});
  await plan(sendJob(upstream,author));
  await plan(sendJob(upstream,author),409);
  const first=await waitTask(upstream.id);
  assert.equal(requests.length,count+1);
  await plan(sendJob(downstream,role),409);
  await plan(sendJob(first,author,1,'Add evidence'));
  const second=await waitTask(upstream.id);
  assert.match(requests.at(-1).messages.at(-1).content,/Add evidence/);
  assert.equal((await snapshot(upstream.id,2)).agent,'author');
  const approvedText='Approved proposal with sources';
  await plan({op:'revise',id:upstream.id,version:2,body:approvedText});
  await plan({op:'revise',id:upstream.id,version:2,body:'Lost edit'},409);
  await plan({op:'approve',...ref(second),version:2},409);
  await plan({op:'approve',...ref(second),version:3});
  await plan({op:'revise',id:upstream.id,version:3,body:'Locked'},409);
  assert.equal(requests.length,count+2);
  await plan(sendJob(downstream,role));
  await waitTask(downstream.id);
  const received=requests.at(-1).messages.at(-1).content;
  assert.ok(received.includes(approvedText));
  assert.ok(received.includes(resultCard.answer));
  assert.ok(!received.includes('Do not hand off v2'));
  assert.equal(requests.at(-1).model,'second');
  assert.equal((await snapshot(upstream.id,3)).agent,'You');
  assert.equal((await snapshot(upstream.id,1)).model,'first');
  if (process.platform === 'win32') return;
  const chat=await api('sessions',{mode:'chat',title:'ACP driver'},201);
  const root='sessions/'+chat.id;
  await api(root+'/board',{action:'role',role:{...role,instructions:role.instructions+'\nPrivate reviewer instructions'}});
  const send=async user_text=>{
    await api(root+'/turns',{mode:'chat',provider_id:'testagy',model_id:'fixture',user_text});
    for(let i=0;i<250;i++){
      const b=await api(root+'/board');
      if(b.status!=='streaming'){assert.equal(b.status,'idle');return b;}
      await delay(40);
    }
    assert.fail('ACP test timed out');
  };
  assert.equal((await send('no roles')).cards.length,0);
  await api(root+'/board',{action:'acp_roles',enabled:true});
  const after=await send('use roles');
  assert.equal(after.cards.length,1);
  assert.equal(after.cards[0].status,'done');
  assert.equal(after.cards[0].agent,role.name);
  assert.match(requests.at(-1).messages.at(-1).content,/Private reviewer instructions/);
  await api(root+'/board',{action:'acp_roles',enabled:false});
  assert.equal((await send('disabled')).cards.length,1);
});
