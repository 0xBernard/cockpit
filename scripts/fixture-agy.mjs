#!/usr/bin/env node
// Test-only ACP peer. Launch the same stdio relay a supporting AGY client would.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

assert.equal(process.argv[2], 'acp');
let servers = [];
for await (const line of createInterface({input:process.stdin})) {
  const {id,method,params} = JSON.parse(line);
  let result = {};
  if (method === 'initialize') result = {protocolVersion:1,agentCapabilities:{loadSession:true}};
  if (['session/new','session/resume','session/load'].includes(method)) {
    servers = params.mcpServers;
    result = {sessionId: 'fixture'};
  }
  if (method === 'session/prompt') {
    const prompt = params.prompt[0].text;
    const enabled = prompt.endsWith('use roles');
    assert.equal(servers.length, enabled ? 1 : 0);
    if (enabled) {
      assert.match(prompt,/Check the assumptions/);
      assert.doesNotMatch(prompt,/Private reviewer instructions/);
      const {command,args,env} = servers[0];
      const child = spawn(command,args,{env:{...process.env,...Object.fromEntries(env.map(e=>[e.name,e.value]))},stdio:['pipe','pipe','inherit']});
      const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
      const rpc = async (method,params={})=>{
        child.stdin.write(JSON.stringify({id:1,jsonrpc:'2.0',method,params})+'\n');
        return JSON.parse((await lines.next()).value).result;
      };
      await rpc('initialize',{protocolVersion:'2025-06-18'});
      assert.deepEqual((await rpc('tools/list')).tools.map(t=>t.name),['consult_role', 'dispatch_swarm']);
      const call = role => rpc('tools/call',{name:'consult_role',arguments:{role,task:'Check design'}});
      assert.equal((await call('unknown')).isError,true);
      const reply=await call('reviewer');
      assert.equal(reply.isError,false,JSON.stringify(reply));
      assert.match(reply.content[0].text,/from second/);
      assert.equal((await call('reviewer')).isError,true);
      child.stdin.end();
    }
    console.log(JSON.stringify({jsonrpc:'2.0',method:'session/update',params:{sessionId:'fixture',update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text:'Reviewed'}}}}));
    result={stopReason:'end_turn'};
  }
  if (id != null) console.log(JSON.stringify({jsonrpc:'2.0',id,result}));
}
