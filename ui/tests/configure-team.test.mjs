import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const { render } = await server.ssrLoadModule('svelte/server');
const { default: Configure } = await server.ssrLoadModule('/src/lib/components/ConfigureTeam.svelte');
const { default: Usage } = await server.ssrLoadModule('/src/lib/components/UsagePopover.svelte');

test('team planner offers only enabled, reachable models and starts without an apply action', () => {
  const profile = { enabled: true, health: { reachable: true, authenticated: true }, models: [{model_id:'m',display_name:'Model'}] };
  cockpit.providers = [
    { ...profile, id:'p', name:'Connected' },
    { ...profile, id:'off', name:'Disabled', enabled:false },
    { ...profile, id:'bad', name:'Offline', health:{reachable:false} }
  ];
  cockpit.liveProviderIds = ['p','off','bad'];
  cockpit.daemonStatus = 'connected';
  const html = render(Configure, { props:{session:'one',initial:'',close(){},applied(){}} }).body;
  assert.match(html, /Connected \/ Model/);
  assert.match(html, /Preview team/);
  assert.doesNotMatch(html, /Disabled|Offline|Apply changes/);
});

test('confirmed driver updates only its chat without another provider write', () => {
  cockpit.sessions = ['one','two'].map(id => ({id, active_provider:'old', active_model:'old', messages:[]}));
  cockpit.activeSessionId = 'two';
  assert.equal(cockpit.reflectModel('one','p','m'), true);
  assert.equal(cockpit.sessions[0].active_model,'m');
  assert.equal(cockpit.activeSession.active_provider,'old');
});

test('team API submits only the selected planner and request, then applies to the original chat', async t => {
  t.mock.method(transport, 'getCapabilities', async () => ({ capabilities: { model_policy_v1: true } }));
  const calls = [];
  const preview = {session:'s/1',previous:[null,null],expected:[],changes:{driver:null,roles:[],remove:[]}};
  t.mock.method(transport, 'requestJson', async (...args) => { calls.push(args); return preview; });
  const planner = {provider:'p',model:'m'};
  const result = await transport.previewTeam('s/1', planner, 'Assign QA', new AbortController().signal);
  assert.equal(calls.length,1);
  assert.deepEqual(calls[0][2],{action:'preview',planner,goal:'Assign QA'});
  await transport.applyTeam(result);
  assert.equal(calls[1][1],'/api/sessions/s%2F1/board/configure');
  assert.deepEqual(calls[1][2],{action:'apply',preview});
});

test('a missing CLI report does not hide the three Go API meters', () => {
  cockpit.providers = ['opencode','opencode-go'].map(id => ({id,name:id,enabled:true,billing_mode:'subscription',models:[],health:{}}));
  cockpit.quotas = [
    {provider_id:'opencode',windows:[],note:'No CLI limits reported.'},
    {provider_id:'opencode-go',windows:['5h','Weekly','Monthly'].map(label=>({label,used_percent:0,resets_at:'2027-01-14T14:38:54Z'}))}
  ];
  const html = render(Usage).body;
  assert.match(html,/No CLI limits/);
  assert.equal(html.match(/0% used/g)?.length,3);
  assert.equal(html.match(/Resets/g)?.length,3);
});
