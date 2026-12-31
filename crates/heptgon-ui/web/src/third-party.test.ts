import { describe, expect, it } from 'vitest';
// @ts-expect-error -- a build script without type declarations
import { render, textsFor } from '../scripts/third-party.mjs';

const MIT = 'Copyright (c) 2020 A\n\nPermission is hereby granted';

describe('the notices of third party components (NFR-06)', () => {
  it('prints each licence text once, with all components it belongs to', () => {
    const out: string = render([
      { name: 'b', version: '2.0.0', license: 'MIT', texts: [MIT] },
      { name: 'a', version: '1.0.0', license: 'MIT', texts: [`${MIT}\r\n\n`] },
    ]);
    expect(out.split(MIT)).toHaveLength(2);
    expect(out).toContain('Applies to: a 1.0.0, b 2.0.0');
    expect(out.indexOf('a 1.0.0 (MIT)')).toBeLessThan(out.indexOf('b 2.0.0 (MIT)'));
  });

  it('takes the standard text for a component without a licence file', () => {
    const standard = { 'Apache-2.0': 'apache text', 'MPL-2.0': 'mpl text' };
    expect(textsFor({ name: 'x', license: 'MIT/Apache-2.0' }, [], standard)).toEqual(['apache text']);
    expect(textsFor({ name: 'y', license: 'MPL-2.0' }, [], standard)).toEqual(['mpl text']);
    expect(textsFor({ name: 'z', license: 'MPL-2.0' }, ['own'], standard)).toEqual(['own']);
  });

  it('refuses a component whose licence text is not known', () => {
    expect(() => textsFor({ name: 'q', license: 'MIT' }, [], {})).toThrow('q: no licence text');
  });
});
