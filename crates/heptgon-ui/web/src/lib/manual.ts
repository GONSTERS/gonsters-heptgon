/** The few parts of Markdown that the user manual uses, as data: never as HTML. */

export type Span = { text: string; kind: 'plain' | 'bold' | 'code' };
export type Block = { kind: 'h1' | 'h2' | 'p'; spans: Span[] } | { kind: 'ul' | 'ol'; items: Span[][] };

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
  return markdown
    .split(/\n\s*\n/)
    .flatMap((chunk): Block[] => {
      const lines = chunk.split('\n').filter((line) => line.trim());
      const first = lines[0];
      if (!first) return [];
      const heading = /^(##?) (.*)$/.exec(first);
      if (heading) return [{ kind: heading[1] === '#' ? 'h1' : 'h2', spans: spans(heading[2]!) }];
      const marker = /^(- |\d+\. )/.exec(first)?.[1];
      if (!marker) return [{ kind: 'p', spans: spans(lines.join(' ')) }];
      // An indented line goes on with the item above it.
      const items: string[] = [];
      for (const line of lines) {
        if (/^(- |\d+\. )/.test(line)) items.push(line.replace(/^(- |\d+\. )/, ''));
        else items[items.length - 1] += ` ${line.trim()}`;
      }
      return [{ kind: marker === '- ' ? 'ul' : 'ol', items: items.map(spans) }];
    });
}
