// Exercise the real daemon, including parallel HTTP streams, without external inference.
import { test } from 'node:test';
import { randomBytes } from 'node:crypto';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';

test('driver fans out to eight concurrent workers and two independent verifiers', { timeout: 30000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'cockpit-swarm-'));
  const exe = process.env.COCKPIT_TEST_DAEMON || resolve('target/release', process.platform === 'win32' ? 'cockpitd.exe' : 'cockpitd');
  // Optional local benchmark. Capture only synthetic fixture traffic, never user sessions.
  const benchmark = process.env.COCKPIT_SWARM_BENCH;
  const requests = [];
  if (benchmark) t.after(() => writeFile(benchmark, JSON.stringify(requests)));
  const workers = Array.from({length: 8}, (_, n) => ({name:'worker-' + n, role:'@driver', task:'Investigate component ' + n + (benchmark ? '. Check error handling, persistence and concurrency. Preserve data and document limitations.'.repeat(10) : '')}));
  const checks = [0, 4].map(i => ({name:'verify-' + i, role:'review', task:'Validate reports', checks:workers.slice(i, i+4).map(w=>w.name)}));
  let pinned = false, routed = 0;
  let corrections = 0, rechecks = 0;
  let running = 0, peak = 0, synthesized = false, consulted = false;
  const evidence = 'Worker evidence\nSTATUS: completed';
  const fixture = createServer(async (req, res) => {
    if (req.method === 'GET') return res.end(JSON.stringify({data:[{id:'model'}]}));
    let data = '';
    for await (const chunk of req) data += chunk;
    const body = JSON.parse(data);
    if (benchmark) requests.push(body.messages);
    const last = body.messages.at(-1);
    const prompt = last.content;
    let content = evidence;
    let tool;
    if (prompt.startsWith('COCKPIT SWARM PLAN')) {
      if (pinned) {
        assert.ok(prompt.includes('Required worker roles: ["Code Writer"]'));
        assert.ok(prompt.includes('Required verifier roles: ["review"]'));
        assert.ok(prompt.endsWith('Task: check routing'));
      }
      content = JSON.stringify([...workers.map(w=>pinned?{...w,role:'Code Writer'}:w), ...checks]);
    } else if (prompt.includes('Swarm delegation is complete')) {
      synthesized = prompt.includes('Independent check') && prompt.includes('Worker evidence');
      assert.ok(prompt.includes('"verified":true'));
      assert.ok(prompt.includes('"verified":false'));
      content = 'Final report';
    } else if (prompt.includes('Recheck corrections against')) {
      rechecks++;
      assert.equal(body.model, 'review-model');
      assert.ok(prompt.includes('Corrected evidence'));
      assert.ok(prompt.includes('Check edge case'));
      content = JSON.stringify({summary:'Only the first fix passed',verified:['worker-0']});
    } else if (prompt.includes('Correct confirmed issues')) {
      corrections++;
      assert.equal(body.model, pinned ? 'writer-model' : 'model');
      content = 'Corrected evidence\nSTATUS: completed';
    } else if (prompt.includes('Independently verify the following')) {
      assert.equal(body.model, 'review-model');
      assert.ok(prompt.includes('Worker evidence'));
      const reports = JSON.parse(prompt.split('Do not edit.\n').at(-1));
      const fixes = reports.some(report => report.name === 'worker-0')
        ? {'worker-0':'Check edge case','worker-1':'Check output'} : {};
      content = JSON.stringify({summary:'Independent check', fixes});
    } else if (last.role === 'tool') {
      consulted = prompt === evidence;
      content = 'Consultation complete';
    } else if (prompt.endsWith('native consultation')) {
      assert.ok(body.tools.some(t=>t.function.name === 'consult_role'));
      tool = [{index:0, id:'ask-1', type:'function', function:{name:'consult_role', arguments:JSON.stringify({role:'review',task:'Is it sound?'})}}];
    } else {
      if (pinned) {
        assert.equal(body.model, 'writer-model');
        assert.ok(prompt.includes('Use our writing guidelines.'));
        routed++;
      }
      running++;
      peak = Math.max(peak,running);
      await wait(200);
      running--;
    }
    res.writeHead(200, {'content-type':'text/event-stream'});
    res.end('data: ' + JSON.stringify({choices:[{delta:tool ? {tool_calls:tool} : {content},finish_reason:tool?'tool_calls':'stop'}]}) + '\n\ndata: [DONE]\n\n');
  });
  fixture.listen(0,'127.0.0.1');
  await once(fixture,'listening');
  const config = join(root,'config.toml');
  const token = randomBytes(32).toString('hex');
  const keyFile = join(root,'devbox.key');
  await writeFile(keyFile,token+'\n',{mode:0o600});
  await writeFile(config, '[daemon]\nauth_token_file='+JSON.stringify(keyFile)+'\n[providers.fixture]\ntransport="openai_compat"\nbase_url="http://127.0.0.1:' + fixture.address().port + '/v1"\n');
  const child = spawn(exe, ['--data-dir',root,'--config',config,'--bind','127.0.0.1:0'], {
    windowsHide:true, stdio:['ignore','ignore','inherit'], env:{...process.env, COCKPIT_DATA_DIR:root, COCKPIT_DAEMON_TOKEN:''}
  });
  t.after(async () => {
    if (child.exitCode === null && child.pid) {
      const exited = once(child,'exit');
      child.kill();
      await exited;
    }
    fixture.close();
    await rm(root,{recursive:true,force:true,maxRetries:4});
  });
  async function until(read) {
    for (let i=0;i<200;i++) {
      const result=await read();
      if (result) return result;
      await wait(40);
    }
    throw new Error('Timed out waiting for local daemon or turn');
  }
  const disc = await until(()=>readFile(join(root,'daemon.json'),'utf8').then(JSON.parse).catch(()=>null));
  const unauthorized = await fetch(disc.base_url+'/api/sessions',{headers:{Authorization:'Bearer wrong'}});
  assert.equal(unauthorized.status,401);
  async function api(path,body) {
    const res=await fetch(disc.base_url + '/api/sessions' + path, {method:body?'POST':'GET',headers:{Authorization:'Bearer '+token,'Content-Type':'application/json'},body:JSON.stringify(body)});
    assert.ok(res.ok,'Unexpected HTTP status '+res.status);
    return res.json();
  }
  const session = await api('',{mode:'chat',title:'Test swarm'});
  const base = '/'+session.id;
  await api(base+'/board',{action:'role',role:{name:'review',model:'review-model',provider:'fixture',instructions:'Check independently.'}});
  async function turn(user_text) {
    await api(base+'/turns',{provider_id:'fixture',model_id:'model',mode:'chat',user_text});
    const board=await until(async()=>{const b=await api(base+'/board');return b.status!=='streaming'&&b;});
    assert.equal(board.status,'idle');
    return board;
  }
  const board=await turn('/swarm review all components');
  assert.equal(board.cards.length,13);
  assert.equal(new Set(board.cards.map(c=>c.session_id)).size,10);
  assert.ok(board.cards.every(c=>c.status==='done'));
  assert.equal(peak,8);
  assert.equal(corrections,2);
  assert.equal(rechecks,1);
  assert.ok(synthesized);
  assert.equal((await turn('native consultation')).cards.length,14);
  assert.ok(consulted);
  await api(base+'/board',{action:'role',role:{name:'Code Writer',model:'writer-model',provider:'fixture',instructions:'Use our writing guidelines.'}});
  await assert.rejects(turn('/swarm --worker missing check routing'), /HTTP status 400/);
  pinned = true;
  await turn('/swarm --read-only --worker "Code Writer" --verifier review check routing');
  assert.equal(routed,8);
  assert.equal(corrections,4);
  assert.equal(rechecks,2);
  const branch = await api(base+'/collaboration',{
    action:'background',workers:8,tokens:100000,
    turn:{provider_id:'fixture',model_id:'model',mode:'chat',
      user_text:'/swarm --verifier review --worker "Code Writer" --read-only -- check routing'}
  });
  const background = await until(async()=>{
    const b=await api('/'+branch.id+'/board');
    return b.status!=='streaming' && b;
  });
  assert.equal(background.status,'idle');
  assert.equal(routed,16);
  assert.equal(corrections,6);
  assert.equal(rechecks,3);
});
