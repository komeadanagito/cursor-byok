//! Raster attachments use the real T3 sizing rules and a bounded, acknowledged transport.
import test from 'node:test';
import assert from 'node:assert/strict';
const images = () => import('../../../crates/remote-client/web/images.js');

test('T3 image sizes shrink the longest edge and leave small screenshots unchanged',async()=>{
  const {fitImageAttachmentSize,downscalableImageMimeType} = await import('../../../crates/remote-client/web/image-codec.js');
  assert.deepEqual(fitImageAttachmentSize({width:6000,height:4000}),{width:2000,height:1333});
  assert.equal(fitImageAttachmentSize({width:2000,height:90}),null);
  assert.deepEqual(fitImageAttachmentSize({width:1,height:4100}),{width:1,height:2000});
  assert.equal(downscalableImageMimeType('IMAGE/JPG'),'image/jpeg');
  assert.equal(downscalableImageMimeType('image/svg+xml'),null);
});

test('a larger picture is acknowledged in order before any message references its id',async()=>{
  const {sendWithImages} = await images();
  const calls=[];
  const bytes=Uint8Array.from({length:2*96*1024+1},(_,i)=>i%255);
  const picture = new Blob([bytes],{type:'image/jpeg'});
  const reply=await sendWithImages([picture],'',async message=>{calls.push(message);return {type:'done'}},()=>true);
  assert.equal(reply.type,'done');
  assert.deepEqual(calls.map(call=>call.type),['image_chunk','image_chunk','image_chunk','send']);
  assert.deepEqual(calls.slice(0,3).map(c=>c.offset),[0,96*1024,192*1024]);
  assert.deepEqual(calls.slice(0,3).map(c=>c.final),[false,false,true]);
  assert.ok(calls.every(call=>Buffer.byteLength(JSON.stringify({command:call}))<256*1024));
  assert.deepEqual(calls[3],{type:'send',images:[calls[0].id],text:''});
  assert.equal(calls[0].id,calls[2].id);
  assert.deepEqual(Buffer.concat(calls.slice(0,3).map(c=>Buffer.from(c.data,'base64'))),Buffer.from(bytes));
});

test('no prompt is sent after navigating away mid-upload or failing a later attachment',async()=>{
  const {sendWithImages} = await images();
  const picture=new Blob(['small'],{type:'image/png'});
  for (const change of [true,false]) {
    const calls=[];
    const result=await sendWithImages([picture,picture],'test',async message=>{
      calls.push(message);
      return calls.length===2 ? {type:'refused',code:'image_invalid'} : {type:'done'};
    },()=>!(change && calls.length===1));
    assert.equal(result.type,'refused');
    assert.ok(!calls.some(c=>c.type==='send'));
    assert.deepEqual(calls.filter(c=>c.type==='image_cancel').map(c=>c.id),calls.filter(c=>c.type==='image_chunk').map(c=>c.id));
  }
});

test('the image quota, frame size and unsupported types fail locally before any transfer',async()=>{
  const {sendWithImages} = await images();
  const pic=new Blob(['small'],{type:'image/png'});
  const tooLarge=new Blob([new Uint8Array(4*1024*1024)],{type:'image/jpeg'});
  for (const [list,text,code] of [
    [Array(5).fill(pic),'','image_too_large'],[[pic,tooLarge],'','image_too_large'],
    [[new Blob(['x'],{type:'image/svg+xml'})],'','image_invalid'],[[pic],'中'.repeat(90000),'message_too_large']
  ]) {
    const result=await sendWithImages(list,text,()=>assert.fail('must fail locally'),()=>true);
    assert.equal(result.code,code);
  }
});

test('image drafts stay in memory per conversation, retry on rejection, and release after acceptance or revocation', async()=>{
  const {ImageDrafts} = await images();
  const drafts=new ImageDrafts();
  const pic=new Blob(['hello'],{type:'image/png'});
  drafts.add('a',pic);
  assert.equal(drafts.list('a').length,1);
  assert.equal(drafts.list('b').length,0);
  drafts.add('b',pic);
  const rejected=await drafts.send('a','first',async()=>({type:'refused',code:'image_busy'}),()=>true);
  assert.equal(rejected.code,'image_busy');
  assert.equal(drafts.list('a').length,1);
  await drafts.send('a','retry',async()=>({type:'done'}),()=>true);
  assert.equal(drafts.list('a').length,0);
  assert.equal(drafts.list('b').length,1);
  drafts.clear();
  assert.equal(drafts.list('b').length,0);
});

test('an image-only history row remains visible without a copy-empty-text action', async()=>{
  const {Transcript}=await import('../../../crates/remote-client/web/chat.js');
  const element=()=>({
    children:[],dataset:{},style:{},setAttribute(){},addEventListener(){},
    append(...children){this.children.push(...children)},
    insertBefore(node){this.append(node)},
    replaceChildren(...nodes){this.children=nodes},
  });
  globalThis.document={createElement:element,createElementNS:element};
  const root=element();
  new Transcript(root).draw([{key:'1',kind:'human',images:2,text:''}]);
  assert.equal(root.children[0].children.length,1);
  assert.ok(JSON.stringify(root.children[0]).includes('2 '));
});
