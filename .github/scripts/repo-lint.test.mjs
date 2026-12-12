import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { lintDependencies, lintRepository } from './repo-lint.mjs';

function workspace(t, changes = {}) {
  const root = mkdtempSync(join(tmpdir(), 'repo-gate-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const version = '{"version":"1.2.3"}';
  const files = {
    'server/src/api.rs': '//! Serves requests.\nconst SQL: &str = "SELECT count(*) FROM calls";',
    'server/migrations/0001_initial.sql': '',
    'server/prompt/cursor/modes/agent.json': '{}',
    'server/prompt/cursor/agent/prompt.md': 'instructions',
    'server/prompt/cursor/agent/runtime.md': 'runtime',
    'apps/desktop/package.json': version,
    'apps/desktop/src-tauri/tauri.conf.json': version,
    'apps/workspace-symbols/package.json': version,
    ...changes,
  };
  for (const [name, value] of Object.entries(files)) {
    if (value === null) { delete files[name]; continue; }
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), value);
  }
  return (packages = []) => lintRepository(root, Object.keys(files), packages).join('\n');
}

test('a documented module, explicit projection, complete mode and matching versions pass', t => {
  assert.equal(workspace(t)(), '');
});

test('the failing source path and line identify the missing responsibility or wildcard projection', t => {
  const errors = workspace(t, {
    'server/src/api.rs': '// not a module doc\nlet sql = r#"Select\n   * from calls"#;',
    'crates/shared/src/lib.rs': '//!\nmod users;',
    'apps/semantic-mcp/tests/stdio.rs': 'fn main() {}',
  })();
  for (const path of ['server/src/api.rs:1', 'server/src/api.rs:2', 'crates/shared/src/lib.rs:1', 'apps/semantic-mcp/tests/stdio.rs:1']) {
    assert.ok(errors.includes(path), errors);
  }
});

test('duplicate, skipped and malformed migration numbers fail even with ordered filenames', t => {
  const errors = workspace(t, {
    'server/migrations/0001_duplicate.sql': '',
    'server/migrations/0003_skipped.sql': '',
    'server/migrations/004_malformed.sql': '',
  })();
  for (const name of ['0001_duplicate.sql', '0003_skipped.sql', '004_malformed.sql']) assert.ok(errors.includes(name), errors);
});

test('a missing runtime, an orphan prompt and a mismatched extension version are all reported', t => {
  const errors = workspace(t, {
    'server/prompt/cursor/agent/runtime.md': null,
    'server/prompt/cursor/full/prompt.md': 'instructions',
    'apps/workspace-symbols/package.json': '{"version":"0.0.1"}',
  })();
  for (const name of ['agent/runtime.md', 'modes/full.json', 'apps/workspace-symbols/package.json']) assert.ok(errors.includes(name), errors);
});

test('Cargo requirements ignore features but reject new splits, including a third allowed-name version', t => {
  const check = workspace(t);
  const pkg = (name, dependencies) => ({
    name, manifest_path: join(process.cwd(), name, 'Cargo.toml'),
    dependencies: dependencies.map(([name, req]) => ({ name, req, source: 'registry+crates.io' })),
  });
  const known = [pkg('first', [['rmcp', '^0.8.5'], ['serde', '^1']]), pkg('second', [['rmcp', '^3'], ['serde', '^1']])];
  assert.equal(check(known), '');
  const errors = check([...known, pkg('third', [['rmcp', '^4'], ['serde', '^2']])]);
  assert.match(errors, /rmcp.*\^4/);
  assert.match(errors, /serde.*\^2/);
});

test('a core library cannot reach the server through a renamed or indirect path dependency', t => {
  const root = mkdtempSync(join(tmpdir(), 'dep-direction-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // Manifests and paths, not import spellings, identify the forbidden edge.
  const packages = [['crates/semble-core', 'crates/helper'], ['crates/helper', 'server'], ['server', null]]
    .map(([dir, target]) => ({
      name: dir, manifest_path: join(root, dir, 'Cargo.toml'),
      dependencies: target ? [{ name: 'renamed', path: join(root, target), req: '*', source: null }] : [],
    }));
  const errors = lintDependencies(root, packages).join('\n');
  assert.match(errors, /crates\/semble-core.*crates\/helper.*server/);
});
