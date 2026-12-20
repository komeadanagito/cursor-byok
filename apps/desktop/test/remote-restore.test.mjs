//! Exercises desktop navigation recovery against the current host snapshot.
import assert from 'node:assert/strict';
import test from 'node:test';
import { initialDraft } from '../../../crates/remote-client/web/model.js';
import * as navigation from '../../../crates/remote-client/web/navigation.js';

const overview = {
  cursor:true,
  agents:[{ id:'codex',available:true }, { id:'claude_code',available:true }],
  workspaces:[
    {id:'/recent',cursor:true,chats:[{id:'t1',agent:'cursor',updatedAt:20}]},
    {id:'/older',chats:[{id:'t2',agent:'claude_code',updatedAt:10}]},
    {id:'/ssh',host:'work',chats:[{id:'read-only',agent:'cursor',updatedAt:30}]},
  ],
};

test('an existing remembered thread wins over recency, even in a read-only workspace', () => {
  assert.deepEqual(navigation.resolveDesktopPlace(overview,{session:'t2'}),{session:'t2'});
  assert.deepEqual(navigation.resolveDesktopPlace(overview,{session:'read-only'}),{session:'read-only'});
});

test('a removed thread falls back to the last writable project and available Agent', () => {
  const missing = { session:'absent',workspace:'/older',agent:'claude_code' };
  assert.deepEqual(navigation.resolveDesktopPlace(overview,missing),{draft:'/older',agent:'claude_code'});
  assert.deepEqual(navigation.resolveDesktopPlace({...overview,agents:overview.agents.slice(0,1)},{...missing,session:'t2'}),{draft:'/older',agent:'codex'});
  assert.deepEqual(navigation.resolveDesktopPlace(overview,{workspace:'/ssh',agent:'codex'}),initialDraft(overview));
  assert.deepEqual(navigation.resolveDesktopPlace(overview,{workspace:'/gone',agent:'codex'}),initialDraft(overview));
});

test('restoring a draft never reuses permissions, worktrees, or arbitrary fields from storage', () => {
  const remembered = {workspace:'/older',agent:'claude_code',worktree:true,branch:'secret',mode:'full-access',text:'do not send'};
  assert.deepEqual(navigation.resolveDesktopPlace(overview,remembered),{draft:'/older',agent:'claude_code'});
  assert.deepEqual(navigation.desktopPlace({...remembered,draft:'/older'}, overview),{workspace:'/older',agent:'claude_code'});
  assert.deepEqual(navigation.desktopPlace({session:'t2'},overview),{session:'t2',workspace:'/older',agent:'claude_code'});
  assert.deepEqual(navigation.resolveDesktopPlace({...overview,cursor:false,agents:[]},remembered),null);
});

test('a promoted draft remembers the new thread before the host updates its list', () => {
  assert.deepEqual(navigation.desktopPlace({session:'created'},overview,{draft:'/older',agent:'codex',mode:'full-access'}),{
    session:'created',workspace:'/older',agent:'codex',
  });
});

test('an unfinished scan is distinct from an absent thread for just that agent', () => {
  const remembered={session:'delayed',workspace:'/older',agent:'codex'};
  assert.equal(navigation.resolveDesktopPlace({...overview,discovering:['codex']},remembered),null);
  assert.deepEqual(navigation.resolveDesktopPlace({...overview,discovering:['claude_code']},remembered),{draft:'/older',agent:'codex'});
  assert.deepEqual(navigation.resolveDesktopPlace({...overview,discovering:['codex']},{workspace:'/older',agent:'codex'}),{draft:'/older',agent:'codex'});
});
