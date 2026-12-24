import { expect, test } from 'vitest';

const sources = {
  ...import.meta.glob<string>(['./**/*.{svelte,ts,js,css}', '!./**/*.test.ts'], {
    query: '?raw',
    import: 'default',
    eager: true,
  }),
  ...import.meta.glob<string>('../index.html', { query: '?raw', import: 'default', eager: true }),
};

/** What the content security policy would block, or what could run text from a device as markup. */
const forbidden = [
  /\{\s*@html/,
  // With or without quotes, and `{style}`. A variable needs another name; `x.style` is allowed.
  /(?<![\w.-])style\s*=(?!=)|\{\s*style\s*\}/i,
  // The SVG namespace is a name, nothing is loaded from it.
  /(?:https?|wss?):\/\/(?!www\.w3\.org\/2000\/svg["'])/i,
  /["'(]\/\/\w/,
];
const violations = (text: string) => forbidden.filter((rule) => rule.test(text)).map(String);

test('the rules find a violation and leave the rest alone', () => {
  for (const bad of [
    '<p>{@html text}</p>',
    '<p>{ @html text}</p>',
    '<p>{\n  @html text}</p>',
    '<p style="color:red">',
    '<p style=color:red>',
    '<p class="a"style=color:red>',
    '<p onclick={() => a}\n  style = color:red>',
    '<p {style}>',
    '<p style={color}>',
    "fetch('http://example.com')",
    '<img src="//example.com/a.png">',
    'url(https://example.com/a.woff2)',
    '"http://www.w3.org/2000/svg.evil"',
  ]) {
    expect(violations(bad), bad).toHaveLength(1);
  }
  for (const good of [
    '<i style:height={h}>',
    '<i style:height=1px>',
    '<style>',
    "if (style === 'a') b.style = c;",
    '<svg xmlns="http://www.w3.org/2000/svg">',
    'a // b',
  ]) {
    expect(violations(good), good).toEqual([]);
  }
});

test('no source breaks a rule', () => {
  expect(Object.keys(sources).length).toBeGreaterThan(8);
  for (const [file, text] of Object.entries(sources)) {
    expect(violations(text), file).toEqual([]);
  }
});
