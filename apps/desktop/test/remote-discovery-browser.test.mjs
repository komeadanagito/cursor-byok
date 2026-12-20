//! Exercises the first overview with real Rust discovery while one CLI is slow to respond.
import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import assert from 'node:assert/strict';
import test from 'node:test';
import {start, unavailable, until} from './remote/browser.mjs';

test('one slow CLI cannot hide another tool’s history or replace a remembered conversation with a draft', {
  skip:unavailable,timeout:30000,
},async t=>{
  const {base,home,host,page}=await start(t);
  const history=join(home,'.claude','projects','local');
  await mkdir(history,{recursive:true});
  await writeFile(join(history,'previous.jsonl'),JSON.stringify({
    cwd:home, type:'user',message:{content:'Already available'},
  })+'\n');
  await writeFile(join(home,'claude'),'#!/bin/sh\nexit 0\n',{mode:0o755});
  await writeFile(join(home,'codex'),`#!/usr/bin/env node
const fs=require('node:fs');
const root=process.env.HOME;
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
  const {id,method}=JSON.parse(line);
  if(id==null)return;
  const send=result=>console.log(JSON.stringify({jsonrpc:'2.0',id,result}));
  if(method==='thread/list'){
    fs.appendFileSync(root+'/scans','1');
    const timer=setInterval(()=>{
      if(!fs.existsSync(root+'/respond'))return;
      clearInterval(timer);
      send({data:[{id:'found',name:null,preview:'Last conversation',cwd:root,updatedAt:1234567890}]});
    },40);
  }else if(method==='thread/resume')send({thread:{id:'found',cwd:root,turns:[]}});
  else send({});
});`,{mode:0o755});
  await host();
  const tab=await page({viewport:{width:1120,height:740}});
  const requests=[];
  tab.on('websocket',socket=>socket.on('framesent',({payload})=>requests.push(JSON.parse(payload))));
  await tab.addInitScript(workspace=>{
    localStorage.setItem('agent-projects',JSON.stringify([workspace]));
    localStorage.setItem('agent-last-place',JSON.stringify({workspace,agent:'codex',session:'codex:found'}));
  },home);
  await tab.goto(base+'#/remote');
  await tab.getByRole('button',{name:'进入 Agent'}).click();
  const frame=tab.frameLocator('iframe');
  await until(()=>requests.some(request=>request.command?.type==='add_project'),'local registration',4500);
  await frame.locator('.thread-main').filter({hasText:'Already available'}).waitFor({timeout:4500});
  assert.equal(requests.some(request=>request.draft || request.attach),false);
  await writeFile(join(home,'respond'),'');
  await until(()=>requests.some(request=>request.attach==='codex:found'),'resume listed session');
  await frame.locator('#name').filter({hasText:'Last conversation'}).waitFor();
  assert.equal(requests.filter(request=>request.attach).length,1);
  assert.equal(requests.some(request=>request.draft || request.command?.type==='send'),false);
  assert.equal(await readFile(join(home,'scans'),'utf8'),'1','no duplicate history scan at startup');
});
