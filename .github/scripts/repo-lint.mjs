import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, relative, sep } from 'node:path';
import { pathToFileURL } from 'node:url';

// Include new worktree files locally; omit ignored build outputs and tracked files since deleted.
export function repositoryFiles(root) {
  return execFileSync('git', ['ls-files', '-coz', '--exclude-standard'], { cwd: root, encoding: 'utf8' })
    .split('\0').filter(file => file && existsSync(join(root, file))).sort();
}

const allowedRequirements = {
  rmcp: ['^0.8.5', '^3'], // Server HTTP client and standalone stdio server.
  tauri: ['^2', '~2.11'], // Desktop and mobile release constraints.
  'tauri-build': ['^2', '~2.6'],
};

const forbiddenLayers = { 'crates/semble-core': ['server', 'apps'] };

export function lintDependencies(root, packages) {
  const errors = [];
  const localPath = path => relative(root, path).split(sep).join('/');
  const requirements = new Map();
  const edges = new Map();
  for (const pkg of packages) {
    const owner = localPath(dirname(pkg.manifest_path));
    edges.set(owner, pkg.dependencies.filter(dep => dep.path).map(dep => localPath(dep.path)));
    for (const dep of pkg.dependencies) {
      if (!dep.source) continue;
      if (!requirements.has(dep.name)) requirements.set(dep.name, new Map());
      const versions = requirements.get(dep.name);
      if (!versions.has(dep.req)) versions.set(dep.req, new Set());
      versions.get(dep.req).add(owner);
    }
  }
  for (const [name, versions] of requirements) {
    if (versions.size < 2 || [...versions.keys()].every(v => allowedRequirements[name]?.includes(v))) continue;
    const details = [...versions].map(([req, owners]) => `${req} (${[...owners].sort().join(', ')})`);
    errors.push(`Cargo manifests: ${name} has split requirements: ${details.sort().join('; ')}`);
  }
  for (const [owner, forbidden] of Object.entries(forbiddenLayers)) {
    const seen = new Set();
    function visit(dir, trail) {
      if (seen.has(dir)) return;
      seen.add(dir);
      if (forbidden.some(layer => dir === layer || dir.startsWith(layer + '/'))) {
        errors.push(`${owner}/Cargo.toml: forbidden dependency: ${trail.join(' -> ')}`);
        return;
      }
      for (const next of edges.get(dir) ?? []) visit(next, [...trail, next]);
    }
    visit(owner, [owner]);
  }
  return errors;
}

export function lintRepository(root, files, packages) {
  const errors = lintDependencies(root, packages);
  const paths = new Set(files);
  const read = file => readFileSync(join(root, file), 'utf8');
  const modes = new Set();
  const prefix = 'server/prompt/cursor/';
  for (const file of files) {
    if (/^(server\/src|crates|apps\/semantic-mcp)\/.*\.rs$/.test(file)) {
      const source = read(file);
      if (!/^\/\/![ \t]+\S/.test(source)) errors.push(`${file}:1: expected a //! module responsibility`);
      if (file.startsWith('server/src/')) {
        // Only check literals: comments may explain why a wildcard projection was removed.
        const tokens = /\/\/[^\n]*|\/\*[\s\S]*?\*\/|r(#{0,255})"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"/g;
        for (const token of source.matchAll(tokens)) {
          if (token[0].startsWith('/')) continue;
          for (const match of token[0].matchAll(/\bselect(?:\s|\\[nrt]|\\\r?\n)+(?:(?:all|distinct)\s+)?(?:\w+\.)?\*/gi)) {
            const line = source.slice(0, token.index + match.index).split('\n').length;
            errors.push(`${file}:${line}: SELECT * is not an explicit column list`);
          }
        }
      }
    }
    if (file.startsWith(prefix)) {
      const mode = /^(?:modes\/([^/]+)\.json|([^/]+)\/(?:runtime|prompt)\.md)$/.exec(file.slice(prefix.length));
      if (mode) modes.add(mode[1] ?? mode[2]);
    }
  }
  if (!modes.size) errors.push(`${prefix}modes: no prompt modes found`);
  for (const mode of modes) {
    for (const asset of [`modes/${mode}.json`, `${mode}/prompt.md`, `${mode}/runtime.md`]) {
      if (!paths.has(prefix + asset)) errors.push(`${prefix}${asset}: missing asset for mode ${mode}`);
    }
  }

  const migrations = files.filter(f => f.startsWith('server/migrations/')).sort();
  const numbers = new Map();
  for (const file of migrations) {
    const match = /^server\/migrations\/(\d{4})_[a-z][a-z0-9]*(?:_[a-z0-9]+)*\.sql$/.exec(file);
    if (!match) { errors.push(`${file}: expected NNNN_lower_snake_case.sql`); continue; }
    const n = Number(match[1]);
    if (numbers.has(n)) { errors.push(`${file}: duplicate migration ${match[1]} (${numbers.get(n)})`); continue; }
    if (n !== numbers.size + 1) errors.push(`${file}: expected migration number ${numbers.size + 1}`);
    numbers.set(n, file);
  }
  if (!numbers.size) errors.push('server/migrations: no numbered migrations found');

  const manifests = ['apps/desktop/package.json', 'apps/desktop/src-tauri/tauri.conf.json', 'apps/workspace-symbols/package.json'];
  const versions = manifests.map(file => paths.has(file) ? JSON.parse(read(file)).version : null);
  for (const [i, version] of versions.entries()) {
    if (typeof version !== 'string' || !version.trim() || version !== versions[0]) {
      errors.push(`${manifests[i]}: version ${JSON.stringify(version)} must match ${manifests[0]} (${versions[0]})`);
    }
  }
  return errors.sort();
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const root = process.cwd();
  const files = repositoryFiles(root);
  // Cargo understands target-specific tables, renamed deps, and inherited workspace requirements.
  const { packages } = JSON.parse(execFileSync('cargo', ['metadata', '--format-version=1', '--no-deps', '--locked', '--offline'], {
    cwd: root, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
  }));
  const manifests = new Set(packages.map(pkg => relative(root, pkg.manifest_path).split(sep).join('/')));
  const errors = lintRepository(root, files, packages);
  for (const file of files.filter(f => f.endsWith('/Cargo.toml') && !manifests.has(f))) {
    errors.push(`${file}: Cargo manifest not covered by workspace metadata`);
  }
  if (errors.length) { console.error(errors.join('\n')); process.exitCode = 1; }
  else console.log('repo-lint: OK');
}
