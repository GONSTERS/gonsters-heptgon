import { expect, test } from 'vitest';
import quality from '../../../../heptgon-core/src/quality.rs?raw';
import { reasonText } from './connections';

/** The names that the daemon sends, from its source. */
const reasons = [
  ...quality.split('impl QualityReason')[1]!.split('impl ')[0]!.matchAll(/Self::\w+ => "(\w+)"/g),
].map((match) => match[1]!);

test('every reason of the daemon has a text in both languages', () => {
  expect(reasons).toHaveLength(quality.split('enum QualityReason {')[1]!.split('}')[0]!.match(/^ {4}\w+,/gm)!.length);
  expect(reasons).toContain('type_mismatch');
  for (const code of reasons) {
    const [en, id] = [reasonText(code, 'en'), reasonText(code, 'id')];
    expect(en, code).toMatch(/^[a-z]+ .*\w$/);
    expect(id, code).toMatch(/^[a-z]+ .*\w$/);
    expect(en, code).not.toBe(id);
    expect(en, code).not.toContain('_');
  }
});

test('an unknown reason is shown itself, as harmless text', () => {
  for (const code of ['new_reason', 'constructor']) expect(reasonText(code, 'en')).toBe(code);
  expect(reasonText('a\u202eb\n', 'id')).toBe('a�b␊');
});
