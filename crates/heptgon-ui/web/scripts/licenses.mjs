// Fails when a package in the lockfile has a licence that is not on the list of deny.toml.
import { readFileSync } from 'node:fs';

/** What ADR-0030 allows beyond the list, by exact package name. */
const APPROVED = {
  '@fontsource-variable/atkinson-hyperlegible-mono': 'OFL-1.1',
  '@fontsource-variable/atkinson-hyperlegible-next': 'OFL-1.1',
  '@axe-core/playwright': 'MPL-2.0',
  'axe-core': 'MPL-2.0',
};

/** The licences deny.toml allows for every crate. */
export function allowed(toml) {
  const list = /^\[licenses\][^[]*^allow = \[([^\]]*)\]/m.exec(toml)?.[1];
  if (!list) throw new Error('deny.toml: no list of allowed licences');
  return [...list.matchAll(/^\s*"([^"]+)"/gm)].map((m) => m[1]);
}

/** One line per package that may not be used. Expressions with inner brackets are refused. */
export function problems(lock, allow) {
  return Object.entries(lock.packages)
    .filter(([path]) => path)
    .flatMap(([path, { name = path.split('node_modules/').pop(), version, license }]) => {
      const ok = (one) => allow.includes(one) || APPROVED[name] === one;
      const expression = String(license).replace(/^\((.*)\)$/, '$1');
      const fits =
        !expression.includes('(') &&
        expression.split(' OR ').some((part) => part.split(' AND ').every(ok));
      return fits ? [] : [`${name} ${version}: ${license ?? 'no licence given'}`];
    });
}

if (import.meta.main) {
  const read = (file) => readFileSync(new URL(file, import.meta.url), 'utf8');
  const lock = JSON.parse(read('../package-lock.json'));
  const found = problems(lock, allowed(read('../../../../deny.toml')));
  for (const line of found) console.error(`licence not allowed: ${line}`);
  if (found.length) process.exit(1);
  console.log(`${Object.keys(lock.packages).length - 1} packages, all licences allowed`);
}
