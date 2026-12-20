//! Verifies T3 thread search matching and keyboard navigation in QueryOne.
import assert from 'node:assert/strict';
import test from 'node:test';
import { workspaceShortcut } from '../../../crates/remote-client/web/navigation.js';

test('find uses the platform shortcut and leaves input methods and modified browser commands alone', () => {
  const key = { code:'KeyF', ctrlKey:true };
  assert.equal(workspaceShortcut(key,false),'find');
  assert.equal(workspaceShortcut({code:'KeyF',metaKey:true},true),'find');
  for (const extra of [{keyCode:229}, {isComposing:true}, {altKey:true}, {repeat:true}, {shiftKey:true}]) {
    assert.equal(workspaceShortcut({...key,...extra},false),null);
  }
});

test('find wraps both ways, counts from one, and handles an empty or shortened thread', async () => {
  const { stepThreadFindIndex, formatThreadFindCount } = await import('../../../crates/remote-client/web/threadFind.js');
  assert.equal(stepThreadFindIndex(2,3,1),0);
  assert.equal(stepThreadFindIndex(0,3,-1),2);
  assert.equal(formatThreadFindCount(7,3),'3/3');
  assert.equal(formatThreadFindCount(0,0),'0/0');
  assert.equal(stepThreadFindIndex(1,0,-1),0);
});

test('matches retain source offsets for combining marks, curly quotes, whitespace and literal punctuation', async () => {
  const { findThreadSearchOccurrences } = await import('../../../crates/remote-client/web/threadSearch.js');
  const lengths = [];
  const text = '“Cafe\u0301”\n  [x] “CAFÉ” [x]';
  assert.deepEqual(findThreadSearchOccurrences(text,'"café" [x]',lengths),[0,14]);
  assert.deepEqual(lengths,[13,10]);
  assert.deepEqual(findThreadSearchOccurrences('A.b a.b aaB','a.b'),[0,4]);
  assert.deepEqual(findThreadSearchOccurrences('测试测试','测试'),[0,2]);
});
