//! Checks that the browser uses the pinned T3 Code modules without a TypeScript runtime.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';

const web = new URL('../../../crates/remote-client/web/', import.meta.url);

test('T3 utility exports run offline at the documented revision', async () => {
  const modules = {
    'draft-hero': ['runMobileComposerTransition'],
    'model-search': ['rankModelPickerSearch'],
    threadSearch: ['findThreadSearchOccurrences','THREAD_FIND_BLOCK_TAGS'],
    'markdown-fence': ['extractFenceTitle'],
    'palette-search': ['rankSearchGroups'],
    'composer-trigger': ['detectComposerTrigger'],
    'image-codec': ['fitImageAttachmentSize'],
  };
  const provenance = await readFile(new URL('../../../UPSTREAM.md', import.meta.url),'utf8');
  for (const [file,names] of Object.entries(modules)) {
    const path = new URL(file+'.js',web);
    const source = await readFile(path,'utf8');
    const version = source.match(/^\/\/! T3 Code .* from ([a-f\d]{40})\./)?.[1];
    assert.ok(version && provenance.includes(version), file);
    assert.doesNotMatch(source, /^import\b|^export.*\bfrom\s*["']|\bimport\s*\(/m);
    const mod = await import(path);
    for (const name of names) assert.ok(mod[name], name);
  }
});

test('model search can find a short query spanning the displayed name and the native ID', async () => {
  const {filterModels} = await import(new URL('tune.js',web));
  const item = {id:'native',name:'beta',label:'Alpha'};
  assert.deepEqual(filterModels([item], '', 'abet'),[item]);
});

test('mobile composer docks once, before the send, with reduced motion and interrupted transitions supported', async t => {
  const {runMobileComposerTransition} = await import(new URL('draft-hero.js',web));
  const root = {dataset:{},style:{setProperty(){},removeProperty(){}}};
  let reduced=false, snapshots=0, updates=0;
  globalThis.window = {matchMedia:query=>({matches:query.includes('width') || reduced})};
  globalThis.document = {
    documentElement:root,
    startViewTransition(update){
      snapshots++;
      update();
      return {finished: Promise.reject(new Error('interrupted by theme switch'))};
    }
  };
  t.after(()=>{delete globalThis.window;delete globalThis.document;});
  const dock = () => runMobileComposerTransition(()=>updates++,{active:true,durationMs:320});
  await dock();
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(snapshots,1);
  assert.equal(updates,1);
  assert.deepEqual(root.dataset,{});
  reduced=true;
  assert.equal(dock(),undefined);
  assert.equal(updates,2);
  assert.equal(snapshots,1);
  reduced=false;
  document.startViewTransition=()=>{throw new Error('view unloaded');};
  await dock();
  assert.equal(updates,3);
});
