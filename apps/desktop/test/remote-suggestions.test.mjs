//! T3 composerTrigger.test.ts cases exercised in QueryOne's browser build.
import assert from 'node:assert/strict';
import test from 'node:test';
const original = () => import('../../../crates/remote-client/web/composer-trigger.js');

test('full-width punctuation starts a new file mention without replacing the previous path', async () => {
  const {detectComposerTrigger,replaceTextRange} = await original();
  const text = '请看，@src/a.ts，@b';
  const range = detectComposerTrigger(text,text.length);
  assert.deepEqual(range, {kind:'path', query:'b',rangeStart:'请看，@src/a.ts，'.length,rangeEnd:text.length});
  const edit = replaceTextRange(text+'...',range.rangeStart,range.rangeEnd,'@book.md');
  assert.equal(edit.text,'请看，@src/a.ts，@book.md...');
  assert.equal(edit.cursor,edit.text.length - 3);
});

test('filenames with parentheses, spaces and Windows separators use T3 Markdown destinations', async () => {
  const {serializeComposerFileLink} = await original();
  assert.equal(serializeComposerFileLink('docs/My File (draft).md'), '[My File (draft).md](docs/My%20File%20%28draft%29.md)');
  assert.equal(serializeComposerFileLink('C:\\repo\\src\\index.ts'), '[index.ts](C:%5Crepo%5Csrc%5Cindex.ts)');
});

test('slash commands ignore rooted paths, and mentions never replace email addresses', async () => {
  const {detectComposerTrigger,isTriggerAtPromptStart} = await original();
  const trigger = value => detectComposerTrigger(value,value.length);
  for (const value of ['/usr/bin', 'mail@domain.test', '查看 src/main.ts', '预算 $20']) assert.equal(trigger(value),null);
  assert.equal(trigger(' /model').kind,'slash-command');
  assert.equal(isTriggerAtPromptStart(' /model',trigger(' /model')),true);
});

const suggestions = () => import('../../../crates/remote-client/web/suggestions.js');

test('file completion replaces only the active token and swallows one existing space', async () => {
  const {triggerFor,applySuggestion} = await suggestions();
  const text = '请看，@src 后面的文字';
  const range = triggerFor(text,7,7);
  const edited = applySuggestion(text,range,{path:'src/My file.ts'});
  assert.equal(edited.text,'请看，[My file.ts](src/My%20file.ts) 后面的文字');
  assert.equal(edited.text.slice(edited.cursor),'后面的文字');
  assert.equal(applySuggestion('changed',range,{path:'private'}),null);
});

test('native tool prompts, partial selection, and email are never consumed by a local shortcut', async () => {
  const {triggerFor,matchingCommands} = await suggestions();
  const text = 'prefix /plan';
  assert.equal(triggerFor(text,text.length,text.length),null);
  assert.equal(triggerFor('@a',0,2),null);
  assert.equal(triggerFor('me@work',7,7),null);
  assert.deepEqual(matchingCommands('unknown'),[]);
  assert.equal(matchingCommands('moD')[0].id,'model');
});

test('a newer search, closed picker or changed project retires every late response',async () => {
  const {fileSearch} = await suggestions();
  const pending=[],seen=[];
  const search = fileSearch(q=>new Promise(resolve=>pending.push({q,resolve})),rows=>seen.push(rows));
  const first=search.start('a'), last=search.start('b');
  const response=path=>({type:'project_files',entries:[{path,kind:'file'}],truncated:false});
  pending[1].resolve(response('B')); await last;
  pending[0].resolve(response('A')); await first;
  const other=search.start('c'); search.cancel();
  pending[2].resolve(response('C')); await other;
  assert.deepEqual(seen,[[{path:'B',kind:'file'}]]);
});

test('project file picker uses T3 Mod+P outside IME composition',async () => {
  const {workspaceShortcut} = await import('../../../crates/remote-client/web/navigation.js');
  assert.equal(workspaceShortcut({code:'KeyP',ctrlKey:true},false),'files');
  assert.equal(workspaceShortcut({code:'KeyP',metaKey:true},true),'files');
  assert.equal(workspaceShortcut({code:'KeyP',metaKey:true,isComposing:true},true),null);
});

test('Enter selects the current suggestion but never submits during composition or a held key',async () => {
  const {listKey} = await suggestions();
  for (const key of ['Enter','Tab']) assert.equal(listKey({key},2,1),'choose');
  for (const other of [{isComposing:true},{repeat:true},{keyCode:229},{shiftKey:true}]) {
    assert.equal(listKey({key:'Enter',...other},2,1),null);
  }
  assert.equal(listKey({key:'Enter'},0,0),null);
  assert.equal(listKey({key:'ArrowDown'},3,2),0);
  assert.equal(listKey({key:'ArrowUp'},3,0),2);
  assert.equal(listKey({key:'Escape'},0,0),'close');
});

test('only UTF-8 and recognized raster images can be displayed as project previews',async () => {
  const {decodePreview} = await import('../../../crates/remote-client/web/projectFiles.js');
  const bytes=Buffer.from('测试\n<script>not markup</script>');
  const bodyBase64=bytes.toString('base64');
  assert.equal(decodePreview({contentType:'text/plain; charset=utf-8',bodyBase64}).text,bytes.toString('utf8'));
  assert.equal(decodePreview({contentType:'image/svg+xml',bodyBase64}),null);
  assert.equal(decodePreview({contentType:'image/png',bodyBase64,truncated:true}),null);
  assert.equal(decodePreview({contentType:'text/html',bodyBase64:'!!'}),null);
  assert.equal(decodePreview({contentType:'image/png',bodyBase64}).blob.type,'image/png');
});
