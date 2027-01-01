// Writes THIRD-PARTY-LICENSES: the licence and copyright texts of everything that is compiled into
// the released programs and pages (NFR-06, ADR-0003). `--check` fails when the file is out of date.
//
//   node scripts/third-party.mjs [--check]
//
// It asks cargo for the crates. Without cargo on this machine, give it what cargo printed elsewhere:
// --meta FILE (cargo metadata) --tree FILE (cargo tree, repeat) --crates DIR (DIR/<name>-<version>).
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const SHIPPED = ['heptgond', 'heptgonctl', 'heptgon-ui', 'heptgon-plugin-sql'];
const TARGETS = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'];
/** Crates published without a licence file, whose text is that of a sibling crate. */
const SIBLING = { 'tonic-prost': 'tonic' };
/** Crates published without a licence file, whose upstream text is kept in deploy/licences. */
const KEPT = { 'cookie-factory': 'cookie-factory-MIT.txt' };
const LICENCE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)/i;
const NOT_COMPILED = new Set(['tests', 'test', 'benches', 'examples', 'target', 'node_modules']);

/** The MIT text for a package that names it but ships no file. */
const mit = (author) => `Copyright (c) ${author}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.`;

const clean = (text) => text.replace(/\r\n?/g, '\n').trim();

/** The texts of one component: its own files, else the standard text of a licence it offers. */
export function textsFor({ name, license }, own, standard) {
  if (own.length) return own;
  const offered = String(license).split(/\s+OR\s+|\//).map((one) => one.trim());
  const known = offered.find((one) => standard[one]);
  if (!known) throw new Error(`${name}: no licence text for ${license}`);
  return [standard[known]];
}

export function render(components) {
  const id = (c) => `${c.name} ${c.version}`;
  const sorted = [...components].sort((a, b) => id(a).localeCompare(id(b), 'en'));
  const texts = new Map();
  for (const component of sorted) {
    for (const text of component.texts.map(clean)) {
      if (!texts.has(text)) texts.set(text, new Set());
      texts.get(text).add(id(component));
    }
  }
  const rule = '='.repeat(80);
  return [
    'Third-party components of Heptgon',
    '',
    'Heptgon is licensed under Apache-2.0 (LICENSE). The programs and pages also contain the components',
    'below, under their own licences. Components under MPL-2.0 are used unmodified; their source is',
    'published on crates.io.',
    '',
    ...sorted.map((c) => `${id(c)} (${c.license})`),
    '',
    ...[...texts].flatMap(([text, users]) => [rule, `Applies to: ${[...users].join(', ')}`, rule, '', text, '']),
  ].join('\n');
}

/** Licence files of one package, also those of code that it carries in sub-folders. */
function filesOf(dir) {
  if (!existsSync(dir)) return [];
  return readdirSync(dir, { withFileTypes: true })
    .sort((a, b) => a.name.localeCompare(b.name, 'en'))
    .flatMap((entry) => {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) return NOT_COMPILED.has(entry.name) ? [] : filesOf(path);
      // Source files such as `license.rs` are not licence texts.
      return LICENCE_FILE.test(entry.name) && !/\.(rs|js|ts)$/.test(entry.name) ? [readFileSync(path, 'utf8')] : [];
    });
}

function options(argv) {
  const found = { check: false, tree: [] };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--check') found.check = true;
    else if (argv[i] === '--tree') found.tree.push(argv[(i += 1)]);
    else if (argv[i] === '--meta' || argv[i] === '--crates') found[argv[i].slice(2)] = argv[(i += 1)];
    else throw new Error(`unknown argument ${argv[i]}`);
  }
  return found;
}

function main(argv) {
  const web = join(dirname(fileURLToPath(import.meta.url)), '..');
  const root = join(web, '../../..');
  const given = options(argv);
  const cargo = (...args) => execFileSync('cargo', args, { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 });
  const meta = JSON.parse(given.meta ? readFileSync(given.meta, 'utf8') : cargo('metadata', '--format-version', '1', '--locked'));
  const trees = given.tree.length
    ? given.tree.map((file) => readFileSync(file, 'utf8'))
    : TARGETS.map((target) =>
        cargo('tree', '--locked', '-e', 'normal', '--target', target, ...SHIPPED.flatMap((p) => ['-p', p]), '--prefix', 'none', '-f', '{p}'),
      );
  const shipped = new Set(trees.flatMap((tree) => tree.split('\n').map((line) => line.split(' ').slice(0, 2).join(' '))));

  const standard = {
    'Apache-2.0': readFileSync(join(root, 'LICENSE'), 'utf8'),
    'MPL-2.0': readFileSync(join(root, 'deploy/licences/MPL-2.0.txt'), 'utf8'),
  };
  const vendored = (p) => p.manifest_path.includes('/third_party/');
  const dirOf = (p) => (vendored(p) ? join(root, 'third_party', p.name) : given.crates ? join(given.crates, `${p.name}-${p.version}`) : dirname(p.manifest_path));
  const crates = meta.packages
    .filter((p) => (p.source !== null || vendored(p)) && shipped.has(`${p.name} v${p.version}`))
    .map((p) => {
      let own = filesOf(dirOf(p));
      const sibling = !own.length && meta.packages.find((other) => other.name === SIBLING[p.name]);
      if (sibling) own = filesOf(dirOf(sibling));
      if (!own.length && KEPT[p.name]) own = [readFileSync(join(root, 'deploy/licences', KEPT[p.name]), 'utf8')];
      return { name: p.name, version: p.version, license: p.license, texts: textsFor(p, own, standard) };
    });

  const lock = JSON.parse(readFileSync(join(web, 'package-lock.json'), 'utf8'));
  const packages = Object.entries(lock.packages)
    .filter(([path, p]) => path && !p.dev)
    .map(([path, p]) => {
      const name = p.name ?? path.split('node_modules/').pop();
      if (!existsSync(join(web, path))) throw new Error(`${name} is not installed: run npm ci --ignore-scripts`);
      const { author } = JSON.parse(readFileSync(join(web, path, 'package.json'), 'utf8'));
      const known = typeof author === 'string' && p.license === 'MIT' ? { ...standard, MIT: mit(author) } : standard;
      return { name, version: p.version, license: p.license, texts: textsFor({ name, license: p.license }, filesOf(join(web, path)), known) };
    });

  const std = {
    name: 'Rust standard library',
    version: /channel = "([^"]+)"/.exec(readFileSync(join(root, 'rust-toolchain.toml'), 'utf8'))[1],
    license: 'MIT OR Apache-2.0',
    texts: ['Copyright (c) The Rust Project Contributors', standard['Apache-2.0']],
  };

  const out = render([...crates, ...packages, std]);
  const file = join(root, 'THIRD-PARTY-LICENSES');
  const count = `${crates.length} crates, ${packages.length} npm packages`;
  if (!given.check) writeFileSync(file, out);
  else if (!existsSync(file) || readFileSync(file, 'utf8') !== out) {
    console.error('THIRD-PARTY-LICENSES is out of date: run node scripts/third-party.mjs');
    process.exit(1);
  }
  console.log(`${given.check ? 'up to date' : 'written'}: ${count}`);
}

if (import.meta.main) main(process.argv.slice(2));
