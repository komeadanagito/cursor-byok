import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { checkDocs } from './docs-check.mjs';

const map = [
  '## Repository map', '```text', '.', '├── .agents/skills/  Area policies',
  '├── apps/           Applications', '│   └── desktop/    Console',
  '└── server/         Backend', '```', '## Area skills',
  '| Area | Skill |', '|---|---|', '| Storage | `storage` |',
].join('\n');

function check(t, changes = {}) {
  const root = mkdtempSync(join(tmpdir(), 'docs-gate-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const docs = {
    'AGENTS.md': map,
    'README.md': '[guide](./README-CN.md#setup)\n`make check`\n`npm --prefix apps/desktop run check`',
    'README-CN.md': '```bash\ncargo test -p cursor-server --test recovery\n```',
    '.agents/skills/storage/SKILL.md': '`server/tests/recovery.rs`',
    'apps/desktop/package.json': '{"scripts":{"check":"exit 0"}}',
    'server/tests/recovery.rs': '//! Recovers data.',
    'Makefile': '.PHONY: check\ncheck:\n\ttrue\n',
    ...changes,
  };
  for (const [file, data] of Object.entries(docs)) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), data);
  }
  return checkDocs(root, Object.keys(docs)).join('\n');
}

test('repository links, command targets and annotated directory trees are resolved without executing examples', t => {
  assert.equal(check(t, {
    'README-CN.md': '[web](https://example.org/no-such-path)\n`~/.local/bin`\n```text\nserver/\n└── tests/\n    └── recovery.rs\n```',
  }), '');
});

test('broken local links, includes, make, npm, and named Rust tests point back to their document', t => {
  const errors = check(t, {
    'README.md': '[broken](./absent.md)\n`server/src/gone.rs`\n```bash\nmake no-target\nnpm --prefix apps/desktop run missing-script\ncargo test --test stale\n```',
  });
  for (const name of ['absent.md', 'server/src/gone.rs', 'no-target', 'missing-script', 'stale']) assert.ok(errors.includes(name), errors);
  assert.match(errors, /README\.md:1/);
});

test('a removed directory in a nested skill tree is flagged, even if its basename survives elsewhere', t => {
  const errors = check(t, { '.agents/skills/storage/SKILL.md': '```text\nserver/\n└── removed/\n    └── recovery.rs\n```' });
  assert.ok(errors.includes('server/removed/recovery.rs'), errors);
});

test('only the Area skills table registers a skill', t => {
  const errors = check(t, { 'AGENTS.md': map.replace('| Storage |', '## Examples\n\n| Storage |') });
  assert.match(errors, /Area skills is missing storage/);
});

test('relative inline paths and later commands in a shell example are checked', t => {
  const errors = check(t, { '.agents/skills/storage/SKILL.md': '`./gone.md`\n```bash\nmake check && npm --prefix apps/desktop run gone\n```' });
  assert.match(errors, /\.agents\/skills\/storage\/gone\.md/);
  assert.match(errors, /unknown npm script.*gone/);
});

test('new source roots, missing apps and unlisted or duplicated skills must be reflected in the map', t => {
  const errors = check(t, {
    'new-root/lib.rs': '', 'apps/mobile/package.json': '{}',
    '.agents/skills/new-skill/SKILL.md': '',
    'AGENTS.md': map + '\n| Other | `storage` |\n| Old | `gone` |',
  });
  for (const name of ['new-root', 'apps/mobile', 'new-skill', 'storage', 'gone']) assert.ok(errors.includes(name), errors);
});
