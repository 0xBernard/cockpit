import test from 'node:test';
import assert from 'node:assert/strict';
import { server } from './workflow-test-env.mjs';

const { render } = await server.ssrLoadModule('svelte/server');
const { default: Panel } = await server.ssrLoadModule('/src/lib/components/BoardPlan.svelte');
function preview(approved) {
  const board = {
    roles: [{name:'Writer'}, {name:'Editor'}],
    artifacts: [{card_id:'a', title:'Outline', version:2}],
    tasks: [
      {id:'a',title:'Outline',role:'Writer',brief:'Draft',depends:[],status:approved?'done':'review',approved},
      {id:'b',title:'Review',role:'Editor',brief:'Check',depends:['a'],status:'draft'}
    ]
  };
  return render(Panel,{props:{session:'test',board,assigned:'Writer',saving:false}}).body;
}
test('Board blocks dependent work until the exact draft is approved', () => {
  const before = preview(null);
  assert.match(before,/Waiting for Outline/);
  assert.match(before,/Blocked/);
  assert.match(before,/Review v2/);
  const after = preview(2);
  assert.match(after,/1 of 2 approved/);
  assert.match(after,/Outline v2/);
  assert.match(after,/Ready/);
  assert.doesNotMatch(after,/Waiting for Outline/);
});
