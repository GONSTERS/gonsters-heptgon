import { describe, expect, it } from 'vitest';
import id from '../../../../../docs/user-manual.id.md?raw';
import en from '../../../../../docs/user-manual.md?raw';
import { tables } from './i18n';
import { blocks, spans } from './manual';

describe('the manual', () => {
  it('reads headings, lists and marks, and a link as its words', () => {
    expect(blocks('# A\n\ntext\nmore\n\n1. one\n   on\n2. two')).toEqual([
      { kind: 'h1', spans: [{ text: 'A', kind: 'plain' }] },
      { kind: 'p', spans: [{ text: 'text more', kind: 'plain' }] },
      { kind: 'ol', items: [[{ text: 'one on', kind: 'plain' }], [{ text: 'two', kind: 'plain' }]] },
    ]);
    expect(spans('see [ui.md](ui.md), **Check** and `x`').map((s) => s.kind)).toEqual(['plain', 'bold', 'plain', 'code']);
  });

  it('has the same parts in both languages', () => {
    const shape = (text: string) => blocks(text).map((b) => (b.kind === 'ul' || b.kind === 'ol' ? `${b.kind}${b.items.length}` : b.kind));
    expect(shape(id)).toEqual(shape(en));
  });

  it.each([
    ['en', en],
    ['id', id],
  ] as const)('names only what the pages call it (%s)', (lang, text) => {
    const labels = new Set<string>(Object.values(tables[lang]));
    const bold = blocks(text)
      .flatMap((b) => ('items' in b ? b.items.flat() : b.spans))
      .filter((s) => s.kind === 'bold');
    // The three headings of trouble are no labels.
    const problems = ['No link', 'A point is bad', 'Nothing arrives at the broker', 'Tidak tersambung', 'Point berstatus bad', 'Tidak ada data di broker'];
    expect(bold.map((s) => s.text).filter((name) => !labels.has(name) && !problems.includes(name))).toEqual([]);
  });
});
