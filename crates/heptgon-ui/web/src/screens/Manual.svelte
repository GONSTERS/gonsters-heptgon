<script lang="ts">
  import id from '../../../../../docs/user-manual.id.md?raw';
  import en from '../../../../../docs/user-manual.md?raw';
  import { blocks, type Span } from '../lib/manual';
  import { prefs } from '../lib/prefs.svelte';

  const manual = $derived(blocks(prefs.lang === 'id' ? id : en));
</script>

{#snippet line(spans: Span[])}
  {#each spans as s, i (i)}
    {#if s.kind === 'bold'}<strong>{s.text}</strong>{:else if s.kind === 'code'}<code>{s.text}</code>{:else}{s.text}{/if}
  {/each}
{/snippet}

<article>
  {#each manual as b, i (i)}
    {#if b.kind === 'h1'}<h1>{@render line(b.spans)}</h1>
    {:else if b.kind === 'h2'}<h2>{@render line(b.spans)}</h2>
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
  code {
    overflow-wrap: anywhere;
  }
</style>
