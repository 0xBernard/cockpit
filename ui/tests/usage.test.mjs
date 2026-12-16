import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cockpit, server, transport } from './workflow-test-env.mjs';

const {render} = await server.ssrLoadModule('svelte/server');
const {default: Usage} = await server.ssrLoadModule('/src/lib/components/UsagePopover.svelte');
cockpit.providers = [{id:'sample', name:'Sample', enabled:true, billing_mode:'subscription', accent:'blue', models:[], health:{reachable:false}}];
cockpit.usageEvents = [];

test('menu separates dollar balances, credit counts, zero usage and resets', () => {
  cockpit.quotas = [{ provider_id:'sample', windows:[
    {label:'Weekly', used_percent:0, resets_at:'1780000000'},
    {label:'Monthly', used_percent:25, used_label:'$5.00', limit_label:'$20.00'}
  ], credits_remaining_usd:12.34, credit_units:'7', usage_usd_24h:0.25 }];
  const content = render(Usage).body;
  for (const label of ['Weekly','0% used','Resets','25% used','$5.00','Prepaid balance','$12.34','Credits remaining','24h usage','$0.25']) {
    assert.ok(content.includes(label), label);
  }
  assert.ok(!content.includes('$7'));
  assert.equal(cockpit.getProviderUsageSummary('sample', Date.now()+1000).quota.credits_remaining_usd,12.34);
});

test('refresh errors clear previously displayed balances', async () => {
  const original = transport.checkProviderQuotas;
  transport.checkProviderQuotas = async () => { throw new Error('offline'); };
  cockpit.pushToast = () => {};
  try {
    await cockpit.refreshQuotas();
    const content = render(Usage).body;
    assert.ok(content.includes('Account usage unavailable'));
    assert.ok(!content.includes('$12.34'));
  } finally {
    transport.checkProviderQuotas = original;
  }
});

test('polling respects the active view, idle threshold and visibility', async () => {
  const { dueMode } = await server.ssrLoadModule('/src/lib/stores/usageRefresh.ts');
  assert.equal(dueMode(59999, 0, 0, true, true), undefined);
  assert.equal(dueMode(60000, 0, 0, true, true), 'visible');
  assert.equal(dueMode(60000, 0, 0, true, false), undefined);
  assert.equal(dueMode(300000, 200000, 0, true, false), 'active');
  assert.equal(dueMode(300000, 0, 0, true, true), undefined);
  assert.equal(dueMode(300000, 200000, 0, false, true), undefined);
});
