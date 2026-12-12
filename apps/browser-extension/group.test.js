//! Verifies concurrent grouping and failed tab creation cleanup.
import assert from 'node:assert/strict';
import test from 'node:test';
import { addToGroup, newGroupedTab } from './group.js';

test('concurrent shares create only one Grok Build group per window', async t => {
  const groups = [];
  const joined = [];
  const oldChrome = globalThis.chrome;
  t.after(() => { globalThis.chrome = oldChrome; });
  globalThis.chrome = {
    tabs: {
      get: async () => ({ windowId: 1 }),
      async group({ tabIds, groupId }) {
        const id = groupId ?? groups.length + 1;
        if (groupId === undefined) groups.push({ id, windowId: 1 });
        joined.push([tabIds[0], id]);
        return id;
      },
    },
    tabGroups: {
      query: async () => groups.filter(group => group.title === 'Grok Build'),
      async update(id, settings) { Object.assign(groups[id - 1], settings); },
    },
  };
  await Promise.all([addToGroup(1), addToGroup(2)]);
  assert.deepEqual(joined, [[1, 1], [2, 1]]);
});

test('a blank tab is closed if grouping it fails', async t => {
  const removed = [];
  const oldChrome = globalThis.chrome;
  t.after(() => { globalThis.chrome = oldChrome; });
  globalThis.chrome = {
    windows: { getAll: async () => [{ id: 1, focused: true }] },
    tabs: {
      create: async () => ({ id: 42 }),
      get: async () => ({ windowId: 1 }),
      group: async () => { throw new Error('group went away'); },
      remove: async id => { removed.push(id); },
    },
    tabGroups: { query: async () => [] },
  };
  await assert.rejects(newGroupedTab(), /group went away/);
  assert.deepEqual(removed, [42]);
});
