//! Verifies the shared Agent workspace chooses a complete, consistent language on desktop and mobile.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { formatAge } from '../../../crates/remote-client/web/model.js';

async function browser(search, language) {
  globalThis.location = { search };
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { language } });
  return import('../../../crates/remote-client/web/copy.js?' + new URLSearchParams({search, language}));
}

test('an explicit desktop language wins over the browser and phones use the browser language', async () => {
  for (const [search, language, expected] of [
    ['?lang=pt-BR', 'zh-CN', 'pt-BR'], ['?lang=zh-CN', 'pt-BR', 'zh-CN'], ['?lang=en-US', 'pt-BR', 'en'],
    ['', 'pt-BR', 'pt-BR'], ['', 'pt-PT', 'pt-BR'], ['?lang=', 'PT-br', 'pt-BR'],
    ['', 'zh-Hans', 'zh-CN'], ['', 'es-MX', 'en'], ['?lang=ja', 'zh', 'en'],
  ]) assert.equal((await browser(search, language)).locale, expected, [search,language].join(' / '));
});

function compareLabels(source, translated, key = '') {
  if (typeof source === 'function') {
    assert.equal(translated?.length, source.length, key);
    const result = translated(7, 13, false);
    assert.equal(typeof result, 'string', key);
    assert.ok(result.trim(), key);
    assert.doesNotMatch(result, /undefined|NaN|\p{Script=Han}/u, key);
    return;
  }
  if (typeof source === 'string') {
    assert.equal(typeof translated, 'string', key);
    assert.ok(translated.trim(), key);
    assert.doesNotMatch(translated, /\p{Script=Han}/u, key);
    return;
  }
  assert.equal(Array.isArray(translated), Array.isArray(source), key);
  assert.deepEqual(Object.keys(translated).sort(), Object.keys(source).sort(), key);
  for (const [name, value] of Object.entries(source)) compareLabels(value, translated[name], key + '.' + name);
}

test('Portuguese includes every Chinese label, nested choice, prompt and formatter signature', async () => {
  const {copy:zh} = await browser('?lang=zh-CN', 'en-US');
  const {copy:en} = await browser('?lang=en-US', 'zh-CN');
  const {copy:pt} = await browser('?lang=pt-BR', 'en-US');
  compareLabels(zh, pt);
  // English uses provider-supplied effort and tool labels directly.
  compareLabels({...en, efforts:zh.efforts, tools:zh.tools}, pt);
  assert.equal(pt.homeTab, 'Conversas');
  assert.equal(pt.settings, 'Configurações');
  assert.equal(pt.efforts.high, 'Alto');
  for (const [id, name] of Object.entries(en.agents)) {
    assert.equal(pt.agents[id], name);
    assert.ok(pt.modelHelp[id].includes(name));
  }
  assert.match(pt.notifications.count(2,true), /2 tarefas .*atenção/);
  assert.match(pt.notifications.count(3,false), /3 tarefas .*concluídas/);
  assert.match(pt.gate[1], /QR/);
  assert.match(pt.access.waiting[1], /códigos/);
  assert.match(pt.access.validFor('04:20'), /04:20/);
  assert.match(pt.refused.image_too_large, /4 imagens.*4 MiB/);
  assert.match(pt.git.committedAndPushed('fe311c'), /fe311c/);
  assert.match(pt.checkpoint.stats(1, 24, 7), /1 arquivo · \+24 −7/);
  assert.match(pt.handoff.prepared('Codex'), /Codex/);
  assert.match(pt.tally.thought(62), /1 min 2 s/);
});

test('Portuguese conversation times and folder labels use local units and place há before the age', async () => {
  const {copy} = await browser('', 'pt-BR');
  const labels = [0, 14, 660, 4320, 20160].map(minutes => formatAge(minutes, 'pt-BR'));
  assert.deepEqual(labels, ['agora', '14 min', '11 h', '3 d', '2 sem']);
  assert.equal(copy.folderNote(1, labels[0], true), '1 conversa, agora');
  assert.equal(copy.folderNote(2, labels[1], false), '2 conversas, há 14 min');
});

test('mobile queue controls, attachments, find, files and tool summaries all use Brazilian Portuguese', async () => {
  await browser('', 'pt-BR');
  const {queueCopy} = await import('../../../crates/remote-client/web/queuedCopy.js');
  const {imageWords} = await import('../../../crates/remote-client/web/images.js');
  const {fileWords, matchingCommands} = await import('../../../crates/remote-client/web/suggestions.js');
  const {findLabel} = await import('../../../crates/remote-client/web/threadFind.js');
  const {words, tallyParts, formatElapsedSeconds, workEntryDisplayLabel} = await import('../../../crates/remote-client/web/timelineCopy.js');
  assert.equal(queueCopy.count(2), '2 mensagens na fila');
  assert.equal(queueCopy.resume, 'Retomar fila');
  assert.match(queueCopy.position(1, 3), /1 de 3/);
  assert.equal(queueCopy.images(1), '1 imagem');
  assert.equal(imageWords.count(2), '2 imagens');
  assert.equal(imageWords.remove, 'Remover imagem');
  assert.equal(fileWords.preview, 'Visualizar arquivo');
  assert.equal(matchingCommands('modelo')[0].id, 'model');
  assert.equal(findLabel, 'Buscar na conversa');
  assert.equal(words.code, 'Copiar código');
  assert.equal(words.files(1), '1 arquivo');
  assert.equal(words.files(2), '2 arquivos');
  assert.deepEqual(tallyParts('ran', 1), ['executou ', ' comando']);
  assert.deepEqual(tallyParts('read', 3), ['leu ', ' arquivos']);
  assert.equal(workEntryDisplayLabel({title:'Read'}), 'Ler');
  assert.equal(workEntryDisplayLabel({title:'Run',command:'git status'}), 'git status');
  assert.equal(formatElapsedSeconds(62), '1 min 02 s');
  assert.equal(formatElapsedSeconds(3610), '1 h 00 min');
});

test('failure to enable notifications is distinct from a failed task in all supported languages', async () => {
  for (const language of ['en-US','zh-CN','pt-BR']) {
    const {copy:{notifications}} = await browser('', language);
    assert.ok(notifications.enableFailed);
    assert.notEqual(notifications.enableFailed, notifications.failed);
  }
});

test('common actions and status labels use the same Portuguese as the QueryOne desktop host', async () => {
  const catalog = locale => JSON.parse(readFileSync(new URL('../src/i18n/locales/' + locale + '.json', import.meta.url)));
  const zh = catalog('zh-CN'), pt = catalog('pt-BR');
  const desktop = new Map(Object.entries(zh).map(([id,text]) => [text,pt[id]]));
  const {copy} = await browser('', 'pt-BR');
  for (const [label, message] of Object.entries({
    设置:copy.settings, 模型:copy.model, 全部模型:copy.allModels, 失败:copy.failed,
    未连接:copy.notConnected, 重试:copy.access.retry, 连接:copy.join, 拒绝:copy.reject,
  })) assert.equal(message, desktop.get(label), label);
});
