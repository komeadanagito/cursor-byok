#!/usr/bin/env node
//! A local Codex protocol fixture that blocks the first turn on a user decision.
const { appendFileSync, existsSync } = require('node:fs');
const { join } = require('node:path');
const { createInterface } = require('node:readline');

const threadId = 'browser-test';
let turn = 0;
const send = message => console.log(JSON.stringify({jsonrpc:'2.0', ...message}));
const notify = (method, fields) => send({method,params:{threadId,...fields}});
const delta = text => notify('item/agentMessage/delta',{delta:text});
const finish = () => notify('turn/completed',{turn:{status:'completed',id:'turn-'+turn}});

createInterface({input:process.stdin}).on('line',line=>{
  const {method,id,params,result}=JSON.parse(line);
  if (id === undefined) return;
  if (result) {
    delta('Decision '+result.decision);
    finish();
    return;
  }
  if (method === 'thread/start') {
    send({id,result:{thread:{id:threadId},model:'local'}});
  } else if (method === 'turn/start') {
    const text = params.input.find(part=>part.type==='text')?.text ?? '';
    const images = params.input.filter(part=>part.type==='image' && part.url.startsWith('data:image/png;base64,')).length;
    appendFileSync(join(process.env.HOME,'calls.jsonl'),JSON.stringify({text,images})+'\n');
    send({id,result:{turn:{id:'turn-'+(++turn)}}});
    if (turn === 1) {
      delta('Working');
      const timer=setInterval(()=>{
        if (!existsSync(join(process.env.HOME,'ready'))) return;
        clearInterval(timer);
        send({id:234,method:'item/commandExecution/requestApproval',params:{threadId,command:'git status'}});
      },50);
    } else {
      delta('Received '+(text || 'picture'));
      finish();
    }
  } else {
    send({id,result:{data:[]}});
  }
});
