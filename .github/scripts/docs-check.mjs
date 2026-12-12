import { readFileSync } from 'node:fs';
import { join, posix } from 'node:path';
import { pathToFileURL } from 'node:url';
import { repositoryFiles } from './repo-lint.mjs';

// Check source-controlled paths, not generated targets, user installation paths or URLs.
export function checkDocs(root, files) {
  const read = file => readFileSync(join(root, file), 'utf8');
  const paths = new Set(files);
  for (const file of files) {
    for (let dir = posix.dirname(file); dir !== '.'; dir = posix.dirname(dir)) paths.add(dir);
  }
  const top = new Set(files.filter(path => path.includes('/')).map(path => path.split('/')[0]));
  const apps = new Set(files.flatMap(path => /^apps\/([^/]+)\//.exec(path)?.slice(1, 2) ?? []));
  const skills = new Set(files.flatMap(path => /^\.agents\/skills\/([^/]+)\//.exec(path)?.slice(1, 2) ?? []));
  const targets = new Set([...read('Makefile').matchAll(/^([\w-]+(?:[ \t]+[\w-]+)*):(?!=)/gm)].flatMap(m => m[1].split(/\s+/)));
  const errors = [];
  const listedSkills = new Set();
  const mapped = new Set();
  const clean = p => posix.normalize(p).replace(/\/$/, '');
  function pathExists(path) {
    if (!path.includes('*')) return paths.has(path);
    return [...paths].some(entry => posix.matchesGlob(entry, path));
  }
  for (const file of ['AGENTS.md', 'README.md', 'README-CN.md', ...[...skills].sort().map(s => `.agents/skills/${s}/SKILL.md`)]) {
    if (!paths.has(file)) { errors.push(`${file}: missing document`); continue; }
    const desktopSkill = /^\.agents\/skills\/(?:frontend|floating-ui|i18n|model-selection)\//.test(file);
    let section = '';
    let fence;
    let tree = [];
    const lines = read(file).split(/\r?\n/);
    for (const [i, line] of lines.entries()) {
      const fail = message => errors.push(`${file}:${i + 1}: ${message}`);
      function checkPath(raw) {
        const path = clean(raw);
        // Concrete generated release filenames use a template in contributor instructions.
        if (/[<>]/.test(path)) { if (!paths.has(posix.dirname(path))) fail(`missing directory: ${posix.dirname(path)}`); }
        else if (!pathExists(path)) fail(`missing repository path: ${path}`);
      }
      const delimiter = /^\s*(`{3,}|~{3,})([\w-]*)\s*$/.exec(line);
      if (delimiter && (!fence || (delimiter[1][0] === fence.delim[0] && delimiter[1].length >= fence.delim.length && !delimiter[2]))) {
        fence = fence ? undefined : { delim: delimiter[1], lang: delimiter[2] };
        tree = [];
        continue;
      }
      if (!fence) {
        const heading = /^##\s+(.+?)\s*$/.exec(line);
        if (heading) section = heading[1];
        if (file === 'AGENTS.md' && section === 'Area skills' && /^\|/.test(line)) {
          const skill = /^\|[^|]+\|\s*`([\w-]+)`\s*\|/.exec(line)?.[1];
          if (skill) {
            if (listedSkills.has(skill)) fail(`duplicate skill: ${skill}`);
            if (!skills.has(skill)) fail(`unknown skill: ${skill}`);
            listedSkills.add(skill);
          }
        }
        for (const link of line.matchAll(/\]\((?:<([^>]+)>|([^\s)]+))(?:\s+"[^"]*")?\)/g)) {
          const target = (link[1] ?? link[2]).split(/[?#]/, 1)[0];
          if (!target || /^(?:[a-z][\w+.-]*:|\/\/)/i.test(target)) continue;
          checkPath(posix.join(posix.dirname(file), decodeURIComponent(target)));
        }
      }
      if (fence && ['', 'text'].includes(fence.lang)) {
        const entry = /^((?:(?:│   |    ))*)[├└]── ([^\s]+)/.exec(line);
        if (!entry) {
          const dir = /^(\.|[.\w/-]+\/)\s*$/.exec(line)?.[1];
          tree = dir ? [dir] : [];
        } else if (tree.length && !entry[2].startsWith('<')) {
          const depth = entry[1].length / 4 + 1;
          const parent = tree[depth - 1];
          if (parent === undefined) { fail(`invalid tree indentation: ${entry[2]}`); continue; }
          const path = clean(posix.join(parent, entry[2]));
          tree.length = depth;
          tree.push(path);
          checkPath(path);
          if (file === 'AGENTS.md' && section === 'Repository map') mapped.add(path);
        }
      }
      const commands = !fence ? [...line.matchAll(/`([^`]+)`/g)].map(m => m[1]) :
        ['bash', 'sh', 'shell', 'console'].includes(fence.lang) ? [line.replace(/\s+#.*$/, '').trim()] : [];
      for (const code of commands.flatMap(sample => sample.split(/\s+(?:&&|\|\|)\s+/))) {
        const make = /^\$?\s*make\s+([\w-]+)/.exec(code);
        if (make && !targets.has(make[1])) fail(`unknown Makefile target: ${make[1]}`);
        const npm = /^\$?\s*npm --prefix\s+([^\s]+)\s+(?:run\s+([^\s]+)|\S+)/.exec(code);
        if (npm) {
          const manifest = clean(npm[1] + '/package.json');
          checkPath(manifest);
          if (paths.has(manifest) && npm[2] && !Object.hasOwn(JSON.parse(read(manifest)).scripts ?? {}, npm[2])) {
            fail(`unknown npm script: ${manifest} -> ${npm[2]}`);
          }
        }
        if (/^\$?\s*cargo test\b/.test(code)) {
          for (const m of code.matchAll(/\s--test(?:\s+|=)([\w-]+)/g)) checkPath(`server/tests/${m[1]}.rs`);
        }
        if (!fence && !/\s/.test(code) && code.includes('/')) {
          const first = code.split('/')[0];
          if (first === '.' || first === '..') checkPath(posix.join(posix.dirname(file), code));
          else if (top.has(first) || first === 'scripts') checkPath(code);
          else if (desktopSkill && first === 'src') checkPath('apps/desktop/' + code);
          else if (desktopSkill && ['components', 'shared', 'features'].includes(first)) {
            const path = 'apps/desktop/src/' + code;
            if (posix.extname(code) || !['.ts', '.tsx'].some(ext => paths.has(path + ext))) checkPath(path);
          }
        }
      }
    }
  }
  const mappedRoots = new Set([...mapped].map(p => p.split('/')[0]));
  for (const dir of top) if (!mappedRoots.has(dir)) errors.push(`AGENTS.md: Repository map is missing ${dir}/`);
  for (const app of apps) if (!mapped.has('apps/' + app)) errors.push(`AGENTS.md: Repository map is missing apps/${app}/`);
  for (const skill of skills) if (!listedSkills.has(skill)) errors.push(`AGENTS.md: Area skills is missing ${skill}`);
  return errors.sort();
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = checkDocs(process.cwd(), repositoryFiles(process.cwd()));
  if (errors.length) { console.error(errors.join('\n')); process.exitCode = 1; }
  else console.log('docs-check: OK');
}
