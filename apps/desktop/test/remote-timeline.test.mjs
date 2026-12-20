//! Checks when to follow a streamed answer, how to fold work and which source gets copied.
import test from 'node:test';
import assert from 'node:assert/strict';

const timeline = () => import('../../../crates/remote-client/web/timeline.js');

test('streaming follows the bottom again within forty pixels and leaves a reader above it alone', async () => {
  const { resolveTimelineIsAtEnd } = await timeline();
  const viewport = { scrollHeight: 1280, clientHeight: 600 };
  for (const [scrollTop, follow] of [[639, false], [640, true], [680, true], [700, true]]) {
    assert.equal(resolveTimelineIsAtEnd({ ...viewport, scrollTop }), follow);
  }
  assert.equal(resolveTimelineIsAtEnd({ scrollHeight: 40, clientHeight: 600, scrollTop: 0 }), true);
});

const user = (key, text, status) => ({ kind: 'human', key, text, status });
const reply = (key, text) => ({ kind: 'assistant', key, text, blocks: [{ kind: 'text', runs: [{ text }] }] });
const work = (key, kind, status) => ({ kind: 'tool', key, tool: { kind, title: 'Action' }, status });
const checkpoint = (id, prompt) => ({ id, prompt, createdMs: 1000, beforeRef: 'r1', afterRef: 'r2', completedMs: 63000 });

test('only the final settled answer of each prompt offers a copy of its original markdown', async () => {
  const { deriveMessagesTimelineRows } = await timeline();
  const rows = [
    user('1', 'start'), reply('2', 'looking'), work('3', 'read'), reply('4', '**done**'),
    user('5', 'next'), reply('6', 'more'), work('7', 'run'),
  ];
  const copies = running => deriveMessagesTimelineRows(rows, [], { running })
    .filter(row => row.kind === 'assistant' && row.copy).map(row => row.copy);
  assert.deepEqual(copies(true), ['**done**']);
  assert.deepEqual(copies(false), ['**done**', 'more']);
  rows.push(reply('8', '  '));
  assert.deepEqual(copies(false), ['**done**']);
});

test('a checkpoint follows the correct answer and trailing work, including repeated and truncated prompts', async () => {
  const { deriveMessagesTimelineRows } = await timeline();
  const prefix = '💬'.repeat(240);
  const rows = [
    user('1', 'fix tests'), user('2', 'fix'), reply('3', 'done'), work('4', 'run'),
    user('5', 'fix'), user('6', prefix + 'more'), user('7', 'sending', 'sending'),
  ];
  const items = [checkpoint('a', 'fix'), checkpoint('b', 'fix'), checkpoint('c', prefix + '…'), checkpoint('d', 'sending')];
  const result = deriveMessagesTimelineRows(rows, items, { running: true });
  assert.deepEqual(result.map(row => row.checkpoint?.id ?? row.rows[0].key), ['1', '2', '3', '4', 'a', '5', 'b', '6', 'c', '7']);
  assert.ok(result.every(row => !row.live));
});

test('a failed step, an edit and live activity stay visible outside the completed work summaries', async () => {
  const { deriveMessagesTimelineRows } = await timeline();
  const rows = [
    user('1', 'start'), work('2', 'read'), { key: '3', kind: 'thinking', seconds: 9 },
    work('4', 'run', 'error'), work('5', 'edit'), work('6', 'run', 'loading'),
    user('7', 'again'), { key: '8', kind: 'thinking' }, { key: '9', kind: 'thinking' },
  ];
  const result = deriveMessagesTimelineRows(rows, [], { running: true });
  assert.deepEqual(result.map(row => row.kind), ['human', 'work-toggle', 'work', 'work', 'work-live', 'human', 'work-toggle']);
  assert.equal(result[1].tally.read, 1);
  assert.equal(result[1].tally.seconds, 9);
  assert.equal(result[1].summaryKind, 'read');
  assert.equal(result[6].summaryKind, 'reasoning');
  assert.deepEqual(result.flatMap(row => row.rows), rows);
});

test('completed history keeps its row identity through streaming, replacement, and insertions', async () => {
  const { computeStableMessagesTimelineRows, deriveMessagesTimelineRows } = await timeline();
  const rows = [user('1', 'start'), work('2', 'read'), work('3', 'search'), reply('4', 'ans')];
  const project = (previous, checkpoints = []) => computeStableMessagesTimelineRows(
    deriveMessagesTimelineRows(rows, checkpoints, { running: true }), previous,
  );
  const first = project({ byId: new Map(), result: [] });
  assert.equal(project(first), first);
  rows[3] = reply('4', 'answer');
  const second = project(first);
  assert.equal(second.result[0], first.result[0]);
  assert.equal(second.result[1], first.result[1]);
  assert.notEqual(second.result[2], first.result[2]);
  rows.unshift(user('old', 'earlier'));
  const third = project(second);
  assert.equal(third.result[2], second.result[1]);
  rows.splice(1, 1);
  assert.equal(project(third).byId.size, 3);
});

test('a running timer is limited to the current unsaved turn, with no made-up historical durations', async () => {
  const { computeElapsedMs, deriveMessagesTimelineRows } = await timeline();
  const rows = [user('1', 'old'), user('2', 'new')];
  const items = ['old', 'new'].map(text => ({ id: text, prompt: text, createdMs: 1000, afterRef: null }));
  const live = running => deriveMessagesTimelineRows(rows, items, { running }).filter(row => row.live).map(row => row.checkpoint.id);
  assert.deepEqual(live(true), ['new']);
  assert.deepEqual(live(false), []);
  assert.equal(computeElapsedMs(1000, 63000), 62000);
  assert.equal(computeElapsedMs(1000, null), null);
  assert.equal(computeElapsedMs(1000, 400), 0);
});

test('command output only auto-scrolls while the reader is within eight pixels of the latest line', async () => {
  const { followsCommandOutput } = await timeline();
  const pane = { scrollHeight: 1360, clientHeight: 360 };
  assert.equal(followsCommandOutput({ ...pane, scrollTop: 991 }), false);
  assert.equal(followsCommandOutput({ ...pane, scrollTop: 992 }), true);
});

test('code headers keep the fenced language and T3 filename/title metadata as plain text', async () => {
  const { fenceHeader } = await timeline();
  assert.deepEqual(fenceHeader('rust title="src/my lib.rs"'), { language: 'rust', title: 'src/my lib.rs' });
  assert.deepEqual(fenceHeader('toml ./Cargo.toml'), { language: 'toml', title: './Cargo.toml' });
  assert.deepEqual(fenceHeader('ts filename=src/index.ts'), { language: 'ts', title: 'src/index.ts' });
  assert.deepEqual(fenceHeader('json title="<img onerror=boom>"'), { language: 'json', title: '<img onerror=boom>' });
  assert.deepEqual(fenceHeader(''), { language: 'text', title: null });
});

test('diff totals abbreviate large edits without rounding a million down to a thousand k', async () => {
  const { formatCompactDiffCount } = await timeline();
  const decimal = new Intl.NumberFormat('en', { maximumFractionDigits: 1 });
  assert.deepEqual([0, 609, 1234, 999_500, 5_614_000, 2_000_000_000].map(n => formatCompactDiffCount(n, decimal)), ['0', '609', '1.2k', '1m', '5.6m', '2b']);
});

test('the elapsed label advances in seconds, then minutes, then hours without displaying fractional time', async () => {
  const { formatElapsedSeconds } = await import('../../../crates/remote-client/web/timelineCopy.js');
  assert.deepEqual([2.7, 61.8, 3725].map(n => formatElapsedSeconds(n, 'en')), ['2s', '1m 01s', '1h 02m']);
  assert.deepEqual([2.7, 61.8, 3725].map(n => formatElapsedSeconds(n, 'zh-CN')), ['2 秒', '1 分 01 秒', '1 小时 02 分']);
});

test('the command label shows the actual action and visible control characters without changing the source', async () => {
  const { workEntryDisplayLabel } = await import('../../../crates/remote-client/web/timelineCopy.js');
  const entry = { kind: 'run', title: 'Run', command: '  cargo test\x1b[1m\x7f\n' };
  assert.equal(workEntryDisplayLabel(entry), 'cargo test␛[1m␡');
  assert.equal(entry.command, '  cargo test\x1b[1m\x7f\n');
  assert.equal(workEntryDisplayLabel({ ...entry, title: 'Check workspace' }), 'Check workspace');
  assert.equal(workEntryDisplayLabel({ kind:'tool', title:'constructor' }), 'constructor');
});

test('an expanded group follows appended work only for an unchanged prefix and a reader at the bottom', async () => {
  const { shouldFollowWorkGroupAppend } = await timeline();
  const before = [work('a', 'read'), work('b', 'run')];
  const after = [...before, work('c', 'search')];
  assert.equal(shouldFollowWorkGroupAppend(before, after, 1), true);
  assert.equal(shouldFollowWorkGroupAppend(before, after, 2), false);
  assert.equal(shouldFollowWorkGroupAppend(before, before, 0), false);
  assert.equal(shouldFollowWorkGroupAppend(before, after.toReversed(), 0), false);
  assert.equal(shouldFollowWorkGroupAppend([], after, 0), false);
});

test('an English step count uses singular for one command and preserves filenames with spaces', async () => {
  const { tallyParts } = await import('../../../crates/remote-client/web/timelineCopy.js');
  const { fenceHeader } = await timeline();
  const { locale } = await import('../../../crates/remote-client/web/copy.js');
  assert.deepEqual(tallyParts('ran', 1), locale === 'pt-BR' ? ['executou ', ' comando'] : locale === 'zh-CN' ? ['运行 ', ' 条命令'] : ['ran ', ' command']);
  assert.deepEqual(tallyParts('read', 2), locale === 'pt-BR' ? ['leu ', ' arquivos'] : locale === 'zh-CN' ? ['读取 ', ' 个文件'] : ['read ', ' files']);
  assert.equal(fenceHeader('rust title="src/a  b.rs"').title, 'src/a  b.rs');
});

test('the Rust wire omits empty text on an image-only turn, keeping its answer and diff on that turn', async () => {
  const { deriveMessagesTimelineRows } = await timeline();
  const rows = [user('1', 'caption'), reply('2','first'),
    {kind:'human',key:'3',images:1}, reply('4','image result'),
    {kind:'human',key:'5',images:2}, reply('6','next image')];
  const result = deriveMessagesTimelineRows(rows,[checkpoint('a','caption'),checkpoint('b',''),checkpoint('c','')],{running:false});
  assert.deepEqual(result.map(row => row.checkpoint?.id ?? row.rows[0].key),['1','2','a','3','4','b','5','6','c']);
});

test('active streaming assistant rows carry streaming=true while settled answers carry streaming=false', async () => {
  const { deriveMessagesTimelineRows } = await timeline();
  const rows = [user('1', 'first'), reply('2', 'settled'), user('3', 'second'), reply('4', 'streaming chunk')];
  const whileRunning = deriveMessagesTimelineRows(rows, [], { running: true }).filter(r => r.kind === 'assistant');
  assert.deepEqual(whileRunning.map(r => [r.id, r.streaming]), [['2', false], ['4', true]]);
  const whenDone = deriveMessagesTimelineRows(rows, [], { running: false }).filter(r => r.kind === 'assistant');
  assert.deepEqual(whenDone.map(r => [r.id, r.streaming]), [['2', false], ['4', false]]);
});
