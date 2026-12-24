import { expect, test } from 'vitest';
import { allowed, problems } from './licenses.mjs';

const check = (packages) => problems({ packages: { '': {}, ...packages } }, ['MIT', 'ISC']);

test('only the listed licences pass', () => {
  expect(
    check({
      'node_modules/a': { license: 'MIT' },
      'node_modules/b': { license: '(MPL-2.0 OR ISC)' },
      'node_modules/c': { license: 'MIT AND ISC' },
      'node_modules/a/node_modules/@fontsource-variable/atkinson-hyperlegible-next': { license: 'OFL-1.1' },
      'node_modules/axe-core': { license: 'MPL-2.0' },
    }),
  ).toEqual([]);
  expect(
    check({
      'node_modules/lightningcss': { license: 'MPL-2.0' },
      'node_modules/lightningcss-linux-x64-gnu': { license: 'MPL-2.0', optional: true },
      'node_modules/a': {},
      'node_modules/b': { license: 'MIT AND GPL-3.0-only' },
      'node_modules/c': { license: '(GPL-3.0-only) AND (ISC OR MIT)' },
      'node_modules/d': { license: 'OFL-1.1' },
      // Installed under the name of an approved package.
      'node_modules/axe-core': { name: 'lightningcss', license: 'MPL-2.0' },
    }),
  ).toHaveLength(7);
});

test('the list of deny.toml is read, without its exceptions', () => {
  const toml = '[licenses]\n# x\nallow = [\n "MIT",\n "ISC",\n]\nexceptions = [{ allow = ["MPL-2.0"], crate = "a" }]';
  expect(allowed(toml)).toEqual(['MIT', 'ISC']);
  expect(() => allowed('')).toThrow();
});
