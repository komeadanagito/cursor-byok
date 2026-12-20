//! Protects remote and settings sections from ancestor resize writes in WebKit's delivery loop.
import assert from 'node:assert/strict';
import test from 'node:test';

test('rows lay out immediately, coalesce later size changes outside observation, and cancel on removal', async t => {
  const { observeRowHeight } = await import('../src/shared/virtual/observeRowHeight.ts');
  const frames = new Map();
  let resize, observed, id = 0;
  const original = {
    ResizeObserver: globalThis.ResizeObserver,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
  };
  t.after(() => {
    for (const [key, value] of Object.entries(original)) {
      if (value === undefined) delete globalThis[key];
      else globalThis[key] = value;
    }
  });
  globalThis.ResizeObserver = class {
    constructor(callback) { resize = callback; }
    observe(node) { observed = node; }
    disconnect() { observed = null; }
  };
  globalThis.requestAnimationFrame = callback => {
    frames.set(++id, callback);
    return id;
  };
  globalThis.cancelAnimationFrame = frame => frames.delete(frame);
  const row = { height: 3047 };
  const heights = [];
  const dispose = observeRowHeight(row, () => heights.push(row.height));
  assert.equal(observed, row);
  assert.deepEqual(heights, [3047]);
  row.height = 3069;
  resize();
  row.height = 3206;
  resize();
  assert.deepEqual(heights, [3047], 'a row resize must not synchronously resize its parent');
  assert.equal(frames.size, 1);
  const [paint] = frames.values();
  frames.clear();
  paint();
  assert.deepEqual(heights, [3047, 3206]);
  resize();
  assert.equal(frames.size, 1);
  dispose();
  assert.equal(observed, null);
  assert.equal(frames.size, 0, 'an unmounted row must not remeasure a reused index');
});
