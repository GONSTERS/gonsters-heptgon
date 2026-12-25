<script module lang="ts">
  /** Lines that are drawn. */
  export const MOST_ROWS = 2000;
</script>

<script lang="ts">
  import type { Row, Skipped } from '../lib/diff';
  import { plain } from '../lib/format';
  import { count, t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';

  /** `added` and `removed` are what a screen reader hears before such a line. */
  let { rows, labelledby, added, removed, wrap = false }: {
    rows: (Row | Skipped)[];
    labelledby: string;
    added: string;
    removed: string;
    /** For text of an agent: long lines wrap, and letters stand in the order they are written in. */
    wrap?: boolean;
  } = $props();

  /** A changed line with what the eye cannot see of it. */
  function visible(line: string, op: string): string {
    const body = line.replace(/[\r\n]+$/, '');
    if (op === ' ') return body.split('\t').map(plain).join('\t');
    const end = line.endsWith('\r\n') ? '␍' : /[\r\n]$/.test(line) ? '' : ' ∅';
    return body.split('\t').map(plain).join('→\t') + end;
  }
</script>

<p class="soft">{t('yaml_marks')}</p>
<!-- svelte-ignore a11y_no_noninteractive_tabindex (it scrolls) -->
<div class={['diff', { wrap }]} tabindex="0" role="region" aria-labelledby={labelledby}>
  {#each rows.slice(0, MOST_ROWS) as row, i (i)}
    {#if 'skipped' in row}
      <div class="soft">⋯ {count(prefs.lang, 'yaml_skipped', row.skipped)}</div>
    {:else}
      <div class={{ a: row.op === '+', d: row.op === '-' }}
        >{#if row.op !== ' '}<span class="unseen">{row.op === '+' ? added : removed}</span
          >{/if}{`${row.op} ${visible(row.line, row.op)}`}</div
      >
    {/if}
  {/each}
  {#if rows.length > MOST_ROWS}
    <div class="soft">{count(prefs.lang, 'yaml_more', rows.length - MOST_ROWS)}</div>
  {/if}
</div>

<style>
  .diff {
    font:
      15px/1.6 var(--mono);
    background: var(--well);
    border: 1px solid var(--rule);
    overflow: auto;
    max-height: 70vh;
    padding: 10px 0;
    margin-block: 10px;
    tab-size: 4;
  }
  .diff div {
    white-space: pre;
    padding: 0 14px;
    min-width: max-content;
  }
  .diff.wrap div {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    min-width: 0;
    unicode-bidi: bidi-override;
    direction: ltr;
  }
  .diff .a {
    background: var(--add);
  }
  .diff .d {
    background: var(--del);
  }
</style>
