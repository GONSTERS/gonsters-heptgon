// The user manuals as two static pages, for a documentation site. Run: node scripts/site.ts <out>
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { blocks, type Block, type Span } from '../src/lib/manual.ts';

const out = process.argv[2];
if (!out) throw new Error('give the folder to write to');

const escape = (text: string) =>
  text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;');

const line = (spans: Span[]) =>
  spans
    .map((s) =>
      s.kind === 'bold' ? `<strong>${escape(s.text)}</strong>` : s.kind === 'code' ? `<code>${escape(s.text)}</code>` : escape(s.text),
    )
    .join('');

const items = (list: Span[][]) => list.map((item) => `<li>${line(item)}</li>`).join('');

function block(b: Block, id: string): string {
  switch (b.kind) {
    case 'h1':
    case 'h2':
    case 'h3':
      return `<${b.kind} id="${id}">${line(b.spans)}</${b.kind}>`;
    case 'p':
      return `<p>${line(b.spans)}</p>`;
    case 'note':
      return `<blockquote>${line(b.spans)}</blockquote>`;
    case 'ul':
      return `<ul>${items(b.items)}</ul>`;
    case 'ol':
      return `<ol${b.start ? ` start="${b.start}"` : ''}>${items(b.items)}</ol>`;
    case 'code':
      return `<pre><code>${escape(b.text)}</code></pre>`;
    case 'table':
      return `<div class="table"><table><thead><tr>${b.head.map((c) => `<th scope="col">${line(c)}</th>`).join('')}</tr></thead><tbody>${b.rows
        .map((row) => `<tr>${row.map((c) => `<td>${line(c)}</td>`).join('')}</tr>`)
        .join('')}</tbody></table></div>`;
  }
}

const style = `
:root { color-scheme: light dark; }
body { margin: 0 auto; max-width: 72ch; padding: 24px 16px; font: 16px/1.6 system-ui, sans-serif; }
h1, h2, h3 { line-height: 1.25; }
h2 { margin-top: 48px; }
pre { overflow-x: auto; padding: 12px; border: 1px solid #8886; border-radius: 4px; }
code { font-family: ui-monospace, monospace; font-size: 0.9em; }
.table { overflow-x: auto; }
table { border-collapse: collapse; }
th, td { text-align: left; vertical-align: top; padding: 6px 16px 6px 0; border-bottom: 1px solid #8886; }
blockquote { margin-inline: 0; padding-left: 16px; border-left: 3px solid #8886; }
`;

const pages = [
  { lang: 'en', source: 'user-manual.md', file: 'index.html', contents: 'Contents', other: ['id.html', 'Bahasa Indonesia'] },
  { lang: 'id', source: 'user-manual.id.md', file: 'id.html', contents: 'Daftar isi', other: ['index.html', 'English'] },
] as const;

mkdirSync(out, { recursive: true });
for (const page of pages) {
  const source = readFileSync(new URL(`../../../../docs/${page.source}`, import.meta.url), 'utf8');
  const parsed = blocks(source);
  const title = parsed.find((b) => b.kind === 'h1');
  const contents = parsed
    .flatMap((b, i) => (b.kind === 'h2' ? [`<li><a href="#s${i}">${line(b.spans)}</a></li>`] : []))
    .join('');
  const body = parsed.map((b, i) => block(b, `s${i}`));
  body.splice(1, 0, `<nav aria-label="${page.contents}"><ul>${contents}</ul></nav>`);
  writeFileSync(
    join(out, page.file),
    `<!doctype html>
<html lang="${page.lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>${escape(title && 'spans' in title ? title.spans.map((s) => s.text).join('') : 'Heptgon')}</title>
<style>${style}</style>
</head>
<body>
<p><a href="${page.other[0]}">${page.other[1]}</a></p>
<main>
${body.join('\n')}
</main>
</body>
</html>
`,
  );
}
