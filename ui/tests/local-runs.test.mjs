import test from 'node:test';
import assert from 'node:assert/strict';
import { server, transport } from './workflow-test-env.mjs';

const { defaults, editScope, makeItems, preset, schedule, stackRequest, workflowKey } =
  await server.ssrLoadModule('/src/lib/components/workflows/localRuns.ts');

const list = [{ title: 'Two features', text: [
  'Shared requirements', '## First feature', '- [ ] A', '- [ ] B',
  '~~~js', '## example', '- [ ] example', '~~~', '## Second feature',
  '- [ ] C', '- [x] Already done', '- [ ] D', '- [ ] E'
].join('\n') }];

test('one file can supply one brief, ordered steps, two items or five unchecked tasks', () => {
  const { mapping } = defaults();
  assert.deepEqual(makeItems(list, mapping), [{ title: list[0].title, steps: [list[0].text] }]);
  const two = makeItems(list, { ...mapping, split: 'heading' });
  assert.deepEqual(two.map(i => i.title), ['First feature','Second feature']);
  assert.match(two[0].steps[0], /## example/);
  assert.match(two[1].steps[0], /^Shared requirements\n\n## Second/);
  const grouped = makeItems(list, { ...mapping, split: 'heading', group: 'steps' });
  assert.deepEqual(grouped, [{ title: list[0].title, steps: two.flatMap(i => i.steps) }]);
  const five = makeItems(list, { ...mapping, split: 'checkbox' });
  assert.deepEqual(five.map(i => i.title), ['A','B','C','D','E']);
  assert.doesNotMatch(JSON.stringify(five), /Already done/);
});

test('literal separator handles CRLF and ambiguous splits fail without dropping the source', () => {
  const { mapping } = defaults();
  const split = { ...mapping, split: 'separator', separator: '.*' };
  const source = text => [{ title: '', text }];
  assert.deepEqual(makeItems(source('Alpha\r\n.*\r\nBeta'), split).map(i => i.title), ['Alpha','Beta']);
  for (const invalid of ['no match', 'missing\n.*', 'A\n.*\n~~~']) {
    assert.throws(() => makeItems(source(invalid), split));
  }
  assert.throws(() => makeItems(source('- [X] all done'), { ...mapping, split:'checkbox' }));
  assert.throws(() => makeItems(source('A\n.*\n'.repeat(32) + 'B'), split), /32 plans/);
  assert.throws(() => makeItems(source('A\n.*\n'.repeat(100) + 'B'), { ...split, group:'steps' }), /100 sections/);
  assert.throws(() => makeItems(source('é'.repeat(132000)), mapping), /256 KiB/);
});

test('preset saves a detached copy and excludes commands, prompts, credentials and timing', () => {
  const settings = defaults();
  settings.limitPaths = true;
  settings.paths = 'src\ntests';
  settings.mapping.split = 'heading';
  settings.mapping.extra = 'SECRET';
  settings.model_id = 'example';
  settings.writer = {api_key:'SECRET'};
  const saved = preset('  By section ', {
    ...settings, workspace_id:'SECRET', checks:['SECRET'], sources:['SECRET'], start_at:123
  });
  settings.model_id = 'changed';
  settings.mapping.level = 3;
  assert.equal(saved.name, 'By section');
  assert.equal(saved.settings.model_id, 'example');
  assert.equal(saved.settings.mapping.level, 2);
  assert.equal(saved.settings.paths, 'src\ntests');
  assert.doesNotMatch(JSON.stringify(saved), /SECRET|start_at/);
  assert.throws(() => preset('invalid', { ...settings, timeout_minutes: 0 }));
});

test('one-shot schedule converts the local window to Unix seconds and rejects invalid times', () => {
  const start = '2030-01-12T22:00', last = '2030-01-13T06:00', stop = '2030-01-13T07:00';
  assert.deepEqual(schedule(start,last,stop,0), {
    start_at:new Date(start).getTime()/1000, last_start:new Date(last).getTime()/1000,
    stop_at:new Date(stop).getTime()/1000
  });
  assert.throws(() => schedule(start,stop,last,0));
  assert.throws(() => schedule(start,last,stop,new Date(stop).getTime()));
  assert.throws(() => schedule('2030-02-30T06:00',last,stop,0));
});

test('authenticated local preview, submission retries and controls use isolated routes', async t => {
  t.mock.method(transport, 'getCapabilities', async () => ({ capabilities: { model_policy_v1: true } }));
  t.mock.method(transport,'getConnection',async () => ({base_url:'http://fixture.invalid',token:'fixture'}));
  const calls = [];
  t.mock.method(globalThis,'fetch',async (url, init) => {
    assert.equal(init.headers.Authorization,'Bearer fixture');
    calls.push([new URL(url).pathname, init.method, init.body && JSON.parse(init.body)]);
    return Response.json({});
  });
  const request = { mode:'read_only', min_free_bytes: 3 * 1024 ** 3 };
  const preview = { request,digest:'pin',readiness:null,branches:[] };
  await transport.previewLocalRun(request);
  await transport.startLocalRun(preview, 'key-1');
  await transport.startLocalRun(preview, 'key-1');
  await transport.listLocalRuns();
  await transport.controlLocalRun('test/run', 'stop');
  assert.deepEqual(calls, [
    ['/api/local-runs/preview','POST',request],
    ['/api/local-runs','POST',{request,digest:'pin',key:'key-1'}],
    ['/api/local-runs','POST',{request,digest:'pin',key:'key-1'}],
    ['/api/local-runs','GET',undefined],
    ['/api/local-runs/test%2Frun/stop','POST',undefined]
  ]);
});

test('new changes use the isolated project by default and restrictions cannot silently widen', () => {
  const settings = defaults();
  assert.equal(settings.mode, 'linked');
  assert.deepEqual(editScope(settings), ['.']);
  settings.mode = 'read_only';
  assert.deepEqual(editScope(settings), []);
  settings.mode = 'linked';
  assert.deepEqual(editScope(settings), ['.']);
  settings.limitPaths = true;
  for (const invalid of ['', '   ', '.', 'src\n.']) {
    settings.paths = invalid;
    assert.throws(() => editScope(settings), /file or folder/);
  }
  settings.paths = 'src\n docs\n';
  assert.deepEqual(editScope(settings), ['src','docs']);
  settings.limitPaths = false;
  const whole = preset('All',settings);
  assert.equal(whole.settings.paths, '');
  assert.deepEqual(editScope(whole.settings), ['.']);
  delete settings.limitPaths;
  const existing = preset('Earlier',settings).settings;
  assert.equal(existing.limitPaths, true);
  assert.deepEqual(editScope(existing), ['src','docs']);
  settings.paths = '';
  assert.throws(() => editScope(preset('Old empty preset',settings).settings));
});


const workflow = { id: 'publish', scope:'workspace', workspace_id:'p' };

test('workflow stacks use one full document per plan, in order, with workflow defaults', () => {
  const second = { title:'Later task', text:'One more feature' };
  const request = stackRequest('p',workflow,[...list,second],defaults());
  assert.deepEqual(request,{
    workspace_id:'p', workflow_id:'publish', workflow_scope:'workspace',
    items:[{title:list[0].title,steps:[list[0].text]}, {title:second.title,steps:[second.text]}],
    mode:'linked', branch_prefix:'local', allowed:['.'], timeout_minutes:240
  });
  assert.notEqual(workflowKey(workflow),workflowKey({...workflow, scope:'global'}));
  assert.throws(() => stackRequest('other',workflow,list,defaults()), /project/);
  assert.throws(() => stackRequest('p',{...workflow,trigger_input_step:'dispatch'},list,defaults()), /trigger/);
});

test('optional disk floor is exact, preserved in presets and never rounded or silently disabled', () => {
  const settings = defaults();
  const build = (options, window) => stackRequest('p',workflow,list,options,window);
  for (const value of ['', '0', ' 0 '])
    assert.ok(!('min_free_bytes' in build({ ...settings, minFreeMiB: value })));
  delete settings.minFreeMiB;
  assert.equal(preset('Earlier',settings).settings.minFreeMiB, '');
  const saved = preset('Keep space',{ ...settings, minFreeMiB: ' 3072 ' }).settings;
  assert.equal(build(saved).min_free_bytes, 3 * 1024 ** 3);
  assert.equal(build(saved,{ start_at:60, last_start:120, stop_at:180 }).min_free_bytes, 3 * 1024 ** 3);
  for (const value of ['-1', '1.5', '4e2', '12MB', '8589934592', null]) {
    const invalid = { ...settings, minFreeMiB: value };
    assert.throws(() => build(invalid), /minimum free space/);
    assert.throws(() => preset('Invalid',invalid), /minimum free space/);
  }
});

test('explicit overrides and schedule are sent without fixed roles or scripts', () => {
  const opts = { ...defaults(), provider_id:'local', model_id:'example', reasoning_effort:'medium',
    mode:'read_only', checks:['ignored'], writer:{ model:'ignored' } };
  const window = {start_at:60,last_start:3600,stop_at:7260};
  const req = stackRequest('p',{...workflow,scope:'global'},list,opts,window);
  assert.equal(req.workflow_scope,'global');
  assert.deepEqual(req.allowed,[]);
  assert.equal(req.timeout_minutes,120);
  assert.equal(req.model_id,'example');
  assert.equal(req.reasoning_effort,'medium');
  assert.equal(req.start_at,60);
  assert.equal(req.stop_at,7260);
  assert.doesNotMatch(JSON.stringify(req),/ignored/);
  assert.throws(() => stackRequest('p',workflow,list,opts,{...window,stop_at:90060}), /one day/);
});

test('external task references belong to one stack, outside saved presets', () => {
  const settings = defaults();
  const build = id => stackRequest('p', workflow, list, settings, undefined, id);
  assert.ok(!('external_task_id' in build('')));
  assert.equal(build('org/repo#42').external_task_id, 'org/repo#42');
  assert.equal(build('a'.repeat(128)).external_task_id.length, 128);
  assert.ok(!('external_task_id' in preset('Personal', settings).settings));
  for (const id of [' ', 'two words', 'id\n', 'a'.repeat(129)])
    assert.throws(() => build(id), /external task ID/);
});
