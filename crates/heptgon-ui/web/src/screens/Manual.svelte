<script lang="ts">
  import id from '../../../../../docs/user-manual.id.md?raw';
  import en from '../../../../../docs/user-manual.md?raw';
  import { blocks, type Span } from '../lib/manual';
  import { prefs } from '../lib/prefs.svelte';

  const manual = $derived(blocks(prefs.lang === 'id' ? id : en));
  const chapters = $derived(manual.flatMap((b, i) => (b.kind === 'h2' ? [{ i, spans: b.spans }] : [])));

  // Not links: the address of the page names the screen.
  function go(i: number) {
    const heading = document.getElementById(`manual-${i}`);
    heading?.scrollIntoView();
    heading?.focus();
  }
</script>

{#snippet line(spans: Span[])}
  {#each spans as s, i (i)}
    {#if s.kind === 'bold'}<strong>{s.text}</strong>{:else if s.kind === 'code'}<code>{s.text}</code>{:else}{s.text}{/if}
  {/each}
{/snippet}

<article>
  {#each manual as b, i (i)}
    {#if b.kind === 'h1'}<h1>{@render line(b.spans)}</h1>
      <ul class="toc">
        {#each chapters as c (c.i)}<li><button type="button" onclick={() => go(c.i)}>{@render line(c.spans)}</button></li>{/each}
      </ul>
    {:else if b.kind === 'h2'}<h2 id="manual-{i}" tabindex="-1">{@render line(b.spans)}</h2>
    {:else if b.kind === 'h3'}<h3>{@render line(b.spans)}</h3>
    {:else if b.kind === 'code'}<pre class="m">{b.text}</pre>
    {:else if b.kind === 'p'}<p>{@render line(b.spans)}</p>
    {:else if b.kind === 'ul'}<ul>{#each b.items as item, j (j)}<li>{@render line(item)}</li>{/each}</ul>
    {:else if b.kind === 'ol'}<ol>{#each b.items as item, j (j)}<li>{@render line(item)}</li>{/each}</ol>
    {/if}
  {/each}
</article>

<style>
  article {
    max-width: 70ch;
  }
  h2 {
    margin-top: 28px;
  }
  h3 {
    margin-top: 18px;
  }
  code {
    overflow-wrap: anywhere;
  }
  /* Long lines wrap: nothing has to be pushed aside, also on a phone. */
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .toc {
    columns: 2 28ch;
    list-style: none;
    padding: 0;
  }
  .toc button {
    background: none;
    border: 0;
    padding: 4px 0;
    min-height: 24px;
    font: inherit;
    color: inherit;
    text-align: left;
    text-decoration: underline;
    cursor: pointer;
  }
</style>
