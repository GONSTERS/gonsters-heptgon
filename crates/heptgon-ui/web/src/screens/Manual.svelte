<script lang="ts">
  import { tick } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import id from '../../../../../docs/user-manual.id.md?raw';
  import en from '../../../../../docs/user-manual.md?raw';
  import { t } from '../lib/i18n';
  import { blocks, type Block, type Span } from '../lib/manual';
  import { prefs } from '../lib/prefs.svelte';

  /** The chapters of each group, by the number of the chapter at which it begins. */
  const GROUPS = [
    [0, 'start'],
    [6, 'connect'],
    [11, 'operate'],
    [20, 'help'],
  ] as const;

  type Chapter = { title: Span[]; blocks: Block[] };

  const chapters = $derived.by(() => {
    const out: Chapter[] = [];
    let intro: Block[] = [];
    for (const b of blocks(prefs.lang === 'id' ? id : en)) {
      if (b.kind === 'h2') out.push({ title: b.spans, blocks: [] });
      else if (out.length) out.at(-1)!.blocks.push(b);
      else if (b.kind !== 'h1') intro.push(b);
    }
    // The introduction belongs to the first chapter.
    out[0]?.blocks.unshift(...intro);
    return out;
  });

  let shown = $state(0);
  let typed = $state('');
  let copied = $state(-1);

  const textOf = (spans: Span[]) => spans.map((s) => s.text).join('');
  const all = (b: Block) =>
    'text' in b ? b.text : textOf('items' in b ? b.items.flat() : 'rows' in b ? [b.head, ...b.rows].flat(2) : b.spans);
  const needle = $derived(typed.trim().toLowerCase());
  const found = $derived(
    new Set(
      chapters.flatMap((c, i) =>
        !needle || `${textOf(c.title)} ${c.blocks.map(all).join(' ')}`.toLowerCase().includes(needle) ? [i] : [],
      ),
    ),
  );
  const groups = $derived(
    GROUPS.map(([from, name], g) => ({
      name,
      chapters: chapters
        .map((c, i) => ({ c, i }))
        .slice(from, GROUPS[g + 1]?.[0])
        .filter(({ i }) => found.has(i)),
    })).filter((g) => g.chapters.length),
  );
  const chapter = $derived(chapters[shown]!);
  const group = $derived(GROUPS.findLast(([from]) => from <= shown)![1]);
  const sections = $derived(chapter.blocks.flatMap((b, i) => (b.kind === 'h3' ? [{ i, spans: b.spans }] : [])));
  // A chapter that opens with text: that text is larger.
  const lead = $derived(chapter.blocks[0]?.kind === 'p' ? 0 : -1);

  // Beside the text the list of chapters is always open.
  const wide = new MediaQuery('min-width: 1100px', true);
  let listOpen = $state(false);

  // Not links: the address of the page names the screen.
  async function go(i: number) {
    shown = i;
    copied = -1;
    listOpen = false;
    await tick();
    scrollTo(0, 0);
    document.querySelector<HTMLElement>('article h1')?.focus();
  }

  function jump(i: number) {
    const heading = document.getElementById(`manual-${i}`);
    heading?.scrollIntoView();
    heading?.focus();
  }

  async function copy(i: number, text: string) {
    await navigator.clipboard.writeText(text);
    copied = i;
  }
</script>

{#snippet line(spans: Span[])}
  {#each spans as s, i (i)}
    {#if s.kind === 'bold'}<strong>{s.text}</strong>{:else if s.kind === 'code'}<code>{s.text}</code>{:else}{s.text}{/if}
  {/each}
{/snippet}

<div class="docs">
  <details class="chapters" open={wide.current || listOpen} ontoggle={(e) => (listOpen = e.currentTarget.open)}>
    <summary>{t('manual_chapters')}</summary>
    <label
      ><span class="unseen">{t('manual_find')}</span><input
        type="search"
        placeholder={t('manual_find')}
        bind:value={typed}
      /></label
    >
    {#each groups as g (g.name)}
      <b>{t(`manual_group_${g.name}`)}</b>
      <ul>
        {#each g.chapters as { c, i } (i)}
          <li>
            <button type="button" aria-current={i === shown ? 'true' : undefined} onclick={() => go(i)}>
              {@render line(c.title)}
            </button>
          </li>
        {/each}
      </ul>
    {/each}
    {#if !groups.length}<p class="soft">{t('find_nothing')}</p>{/if}
  </details>

  <article>
    <p class="path soft">{t('nav_manual')} / {t(`manual_group_${group}`)} / <b>{@render line(chapter.title)}</b></p>
    <h1>{@render line(chapter.title)}</h1>
    {#each chapter.blocks as b, i (`${shown}-${i}`)}
      {#if b.kind === 'h3'}<h2 id="manual-{i}" tabindex="-1">{@render line(b.spans)}</h2>
      {:else if b.kind === 'code'}
        <div class="code">
          {#if navigator.clipboard}
            <div>
              <button type="button" onclick={() => copy(i, b.text)}>{t(copied === i ? 'manual_copied' : 'manual_copy')}</button>
            </div>
          {/if}
          <pre class="m">{b.text}</pre>
        </div>
      {:else if b.kind === 'table'}
        <div class="table">
          <table>
            <thead><tr>{#each b.head as cell, j (j)}<th scope="col">{@render line(cell)}</th>{/each}</tr></thead>
            <tbody>
              {#each b.rows as row, j (j)}
                <tr>{#each row as cell, k (k)}<td>{@render line(cell)}</td>{/each}</tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else if b.kind === 'note'}<p class="box">{@render line(b.spans)}</p>
      {:else if b.kind === 'p'}<p class={{ lead: i === lead }}>{@render line(b.spans)}</p>
      {:else if b.kind === 'ul'}<ul>{#each b.items as item, j (j)}<li>{@render line(item)}</li>{/each}</ul>
      {:else if b.kind === 'ol'}
        <ol class="steps" start={b.start}>
          {#each b.items as item, j (j)}
            <li data-n={(b.start ?? 1) + j}>{@render line(item)}</li>
          {/each}
        </ol>
      {/if}
    {/each}
    <div class="turn">
      {#if shown > 0}
        <button type="button" onclick={() => go(shown - 1)}>
          <span class="soft">{t('manual_previous')}</span>{@render line(chapters[shown - 1]!.title)}
        </button>
      {/if}
      {#if shown < chapters.length - 1}
        <button class="next" type="button" onclick={() => go(shown + 1)}>
          <span class="soft">{t('manual_next')}</span>{@render line(chapters[shown + 1]!.title)}
        </button>
      {/if}
    </div>
  </article>

  {#if sections.length}
    <div class="here">
      <b>{t('manual_here')}</b>
      {#each sections as s (s.i)}
        <button type="button" onclick={() => jump(s.i)}>{@render line(s.spans)}</button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .docs {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 24px;
    align-items: start;
  }
  button {
    border: 0;
    background: none;
    padding: 4px 8px;
    min-height: 26px;
    text-align: start;
    cursor: pointer;
  }
  .table {
    overflow-x: auto;
  }
  .table th,
  .table td {
    text-align: left;
    vertical-align: top;
    padding: 6px 16px 6px 0;
    border-bottom: 1px solid var(--line);
  }
  .chapters summary {
    min-height: 32px;
    font-weight: 700;
    cursor: pointer;
  }
  .chapters label {
    display: block;
    margin-block: 8px;
  }
  .chapters b {
    display: block;
    margin: 14px 8px 4px;
  }
  .chapters ul {
    list-style: none;
    margin: 0 0 0 12px;
    padding: 0;
  }
  .chapters li button {
    width: 100%;
    color: var(--soft);
    border-radius: 6px;
  }
  .chapters li button:hover,
  .chapters li button[aria-current] {
    background: var(--add);
    color: var(--act);
  }
  .chapters li button[aria-current] {
    font-weight: 700;
  }
  article {
    max-width: 720px;
    font-size: 15px;
    line-height: 1.65;
    overflow-wrap: anywhere;
  }
  h1 {
    font-size: 30px;
    margin-block: 6px 14px;
  }
  h2 {
    font-size: 20px;
    margin-top: 30px;
    padding-top: 18px;
    border-top: 1px solid var(--rule);
  }
  article p,
  article ul,
  article ol {
    margin: 0 0 12px;
  }
  h2 {
    margin-bottom: 10px;
  }
  .path b {
    color: var(--ink);
  }
  .lead {
    font-size: 17px;
    color: var(--soft);
  }
  code {
    background: var(--plate);
    border-radius: 4px;
    padding: 1px 5px;
    font-size: 13px;
  }
  .box {
    border-inline-start: 3px solid var(--act);
    border-start-end-radius: 6px;
    border-end-end-radius: 6px;
    background: var(--add);
    padding: 10px 14px;
  }
  .steps {
    list-style: none;
    padding: 0;
  }
  .steps li {
    position: relative;
    padding: 0 0 14px 40px;
  }
  .steps li::before {
    content: attr(data-n);
    position: absolute;
    left: 0;
    top: 0;
    width: 25px;
    height: 25px;
    display: grid;
    place-items: center;
    border: 1.5px solid var(--act);
    border-radius: 50%;
    color: var(--act);
    font-size: 12px;
    font-weight: 700;
  }
  .steps li:not(:last-child)::after {
    content: '';
    position: absolute;
    left: 12px;
    top: 30px;
    bottom: 4px;
    width: 1px;
    background: var(--line2);
  }
  .code {
    margin: 12px 0;
    border: 1px solid var(--rule);
    border-radius: 8px;
    overflow: hidden;
    background: var(--plate);
  }
  .code div {
    border-bottom: 1px solid var(--rule);
  }
  .code button {
    display: block;
    margin-inline-start: auto;
    color: var(--act);
    font-size: 12px;
  }
  /* Long lines wrap: nothing has to be pushed aside, also on a phone. */
  pre {
    margin: 0;
    padding: 12px;
    font-size: 13px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .turn {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    margin-top: 36px;
  }
  .turn button {
    flex: 1 1 200px;
    display: grid;
    padding: 10px 14px;
    border: 1px solid var(--rule);
    border-radius: 8px;
    color: var(--act);
  }
  .turn .next {
    text-align: end;
  }
  .turn span {
    font-size: 12px;
  }
  .here {
    display: none;
  }
  @media (min-width: 1100px) {
    .docs {
      grid-template-columns: 220px minmax(0, 1fr);
    }
    /* The list is a column of its own that stays. */
    .chapters {
      position: sticky;
      top: 16px;
      max-height: calc(100vh - 32px);
      overflow-y: auto;
      padding-inline-end: 8px;
    }
    .table {
    overflow-x: auto;
  }
  .table th,
  .table td {
    text-align: left;
    vertical-align: top;
    padding: 6px 16px 6px 0;
    border-bottom: 1px solid var(--line);
  }
  .chapters summary {
      display: none;
    }
  }
  @media (min-width: 1300px) {
    .docs {
      grid-template-columns: 220px minmax(0, 1fr) 180px;
    }
    .here {
      position: sticky;
      top: 16px;
      display: grid;
      font-size: 13px;
    }
    .here b {
      margin-bottom: 8px;
    }
    .here button {
      color: var(--soft);
    }
  }
</style>
