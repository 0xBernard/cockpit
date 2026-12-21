// Local ACP peer. Exercise the real named-pipe/FIFO relay without a provider account.
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const send = msg => console.log(JSON.stringify({ jsonrpc: '2.0', ...msg }));
const sessions = new Map();
const replies = new Map();
let seq = 0;
function permission(sessionId, toolCall) {
  const id = ++seq;
  const options = ['allow_always', 'reject_once', 'allow_once'].map(kind => ({ kind, optionId: kind + '-id' }));
  send({ id, method: 'session/request_permission', params: {sessionId, toolCall: {toolCallId: String(id), ...toolCall}, options} });
  return new Promise(resolve => replies.set(id, resolve));
}
async function consult(sessionId, server) {
  const env = Object.fromEntries(server.env.map(({name, value}) => [name, value]));
  const relay = spawn(process.argv[2], server.args, { env: {...process.env, ...env}, windowsHide: true });
  const lines = createInterface({ input: relay.stdout })[Symbol.asyncIterator]();
  async function call(method, params) {
    relay.stdin.write(JSON.stringify({jsonrpc: '2.0', id: ++seq, method, params}) + '\n');
    return JSON.parse((await lines.next()).value).result;
  }
  try {
    await call('initialize', { protocolVersion: '2025-06-18' });
    const [{name}] = (await call('tools/list', {})).tools;
    const args = {role: 'QA', task: 'Check the plan'};
    const decision = await permission(sessionId, {kind:'other', title:'mcp__' + server.name + '__' + name, rawInput:args});
    if (decision !== 'allow_once-id') throw Error('Board permission rejected');
    const answer = await call('tools/call', {name, arguments:args});
    if (answer.isError || !answer.content[0].text.includes('Detailed markdown')) throw Error('No adviser response');
  } finally {
    relay.stdin.end();
  }
}
createInterface({input:process.stdin}).on('line', async line => {
  const {method, params, id, result} = JSON.parse(line);
  if (!method) return replies.get(id)?.(result.outcome.optionId);
  if (id == null) return;
  const sid = params.sessionId || String(++seq);
  if (['session/new', 'session/resume', 'session/load'].includes(method)) {
    sessions.set(sid, {server: params.mcpServers[0], fresh: method === 'session/new'});
  }
  if (method !== 'session/prompt') return send({id, result:{sessionId:sid}});
  try {
    const {server, fresh} = sessions.get(sid);
    if (params.prompt[0].text.startsWith('# Work Efficiently') !== fresh) {
      throw Error('Expected Gemini rules exactly on new sessions');
    }
    if (server) await consult(sid, server);
    const command = params.prompt[0].text.split('\n').at(-1);
    const decision = await permission(sid, {title:'Run command', kind:'execute', rawInput:{command}});
    send({method:'session/update', params:{sessionId:sid,update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text:decision}}}});
    send({id,result:{stopReason:'end_turn'}});
  } catch (e) {
    send({id,error:{code:-32000,message:e.message}});
  }
});
