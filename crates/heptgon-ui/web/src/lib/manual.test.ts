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

  it('keeps a fenced block as it is', () => {
    expect(blocks('a\n\n```sh\n# one\n\ntwo\n```\n\n### b')).toEqual([
      { kind: 'p', spans: [{ text: 'a', kind: 'plain' }] },
      { kind: 'code', text: '# one\n\ntwo' },
      { kind: 'h3', spans: [{ text: 'b', kind: 'plain' }] },
    ]);
  });

  it('reads a table', () => {
    const plain = (text: string) => [{ text, kind: 'plain' }];
    expect(blocks('| a | b |\n|---|:--|\n| 1 | `x|y` |')).toEqual([
      { kind: 'table', head: [plain('a'), plain('b')], rows: [[plain('1'), [{ text: 'x|y', kind: 'code' }]]] },
    ]);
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
      .flatMap((b) => (b.kind === 'code' ? [] : 'items' in b ? b.items.flat() : 'rows' in b ? [b.head, ...b.rows].flat(2) : b.spans))
      .filter((s) => s.kind === 'bold');
    expect(bold.map((s) => s.text).filter((name) => !labels.has(name))).toEqual([]);
  });
});
