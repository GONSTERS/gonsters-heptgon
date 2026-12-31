/** The few parts of Markdown that the user manual uses, as data: never as HTML. */

export type Span = { text: string; kind: 'plain' | 'bold' | 'code' };
export type Block =
  | { kind: 'h1' | 'h2' | 'h3' | 'p' | 'note'; spans: Span[] }
  /** `start`: of a numbered list that goes on after something else, such as code. */
  | { kind: 'ul' | 'ol'; items: Span[][]; start?: number }
  | { kind: 'table'; head: Span[][]; rows: Span[][][] }
  | { kind: 'code'; text: string };

export function spans(text: string): Span[] {
  // A link reads as its words: the other documents are not part of the pages.
  return text
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .split(/(\*\*[^*]+\*\*|`[^`]+`)/)
    .filter(Boolean)
    .map((part) => {
      if (part.startsWith('**')) return { text: part.slice(2, -2), kind: 'bold' };
      if (part.startsWith('`')) return { text: part.slice(1, -1), kind: 'code' };
      return { text: part, kind: 'plain' };
    });
}

export function blocks(markdown: string): Block[] {
  // Fenced code comes out first: it may hold blank lines and lines that look like headings.
  return markdown
    .split(/^```[a-z]*\n([\s\S]*?)^```$/m)
    .flatMap((part, i): Block[] => (i % 2 ? [{ kind: 'code', text: part.replace(/\n$/, '') }] : prose(part)));
}

/** The cells of a table line. A `|` inside code does not end a cell. */
function cells(line: string): Span[][] {
  return (line.trim().replace(/^\||\|$/g, '').match(/(`[^`]*`|[^|`])+/g) ?? []).map((cell) => spans(cell.trim()));
}

function prose(markdown: string): Block[] {
  return markdown
    .split(/\n\s*\n/)
    .flatMap((chunk): Block[] => {
      const lines = chunk.split('\n').filter((line) => line.trim());
      const first = lines[0];
      if (!first) return [];
      const heading = /^(#{1,3}) (.*)$/.exec(first);
      if (heading) return [{ kind: `h${heading[1]!.length}` as 'h1' | 'h2' | 'h3', spans: spans(heading[2]!) }];
      if (first.startsWith('> ')) return [{ kind: 'note', spans: spans(lines.map((l) => l.replace(/^> ?/, '')).join(' ')) }];
      if (first.startsWith('|') && /^\|[\s:|-]+\|$/.test(lines[1] ?? '')) {
        const [head, , ...rows] = lines.map(cells);
        return [{ kind: 'table', head: head!, rows }];
      }
      const marker = /^(- |\d+\. )/.exec(first)?.[1];
      if (!marker) return [{ kind: 'p', spans: spans(lines.join(' ')) }];
      // An indented line goes on with the item above it.
      const items: string[] = [];
      for (const line of lines) {
        if (/^(- |\d+\. )/.test(line)) items.push(line.replace(/^(- |\d+\. )/, ''));
        else items[items.length - 1] += ` ${line.trim()}`;
      }
      const start = parseInt(marker, 10);
      return [{ kind: marker === '- ' ? 'ul' : 'ol', items: items.map(spans), ...(start > 1 && { start }) }];
    });
}
