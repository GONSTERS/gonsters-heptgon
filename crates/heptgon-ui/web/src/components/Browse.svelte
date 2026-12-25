<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { object } from '../lib/keep';
  import { nodePath } from '../lib/node-path';
  import { Probe, type Drafted } from '../lib/probe.svelte';
  import type { BrowseNode } from '../lib/types';
  import Mark from './Mark.svelte';

  /** The list is of the settings `of`: other ones drop it. Adding points keeps it. */
  let {
    draft,
    of,
    points,
    onchange,
  }: {
    draft: Drafted;
    of: string;
    points: unknown;
    onchange: (points: unknown[]) => void;
  } = $props();

  const ROWS = 200;
  const probe = new Probe<{ nodes: BrowseNode[] }>();
  const ticked = new SvelteSet<number>();
  let query = $state('');
  let page = $state(0);
  /** For nodes whose type the server does not say. */
  let type = $state('float64');
  let added = $state(0);

  function reset() {
    ticked.clear();
    query = '';
    page = added = 0;
  }
  $effect(() => {
    void of;
    untrack(() => (probe.drop(), reset()));
  });
  onDestroy(probe.drop);

  const nodes = $derived(probe.done?.answer.nodes ?? []);
  const matches = $derived.by(() => {
    const needle = query.toLowerCase();
    const out: number[] = [];
    nodes.forEach((n, i) => {
      if (!needle || `${n.name}\n${n.address}`.toLowerCase().includes(needle)) out.push(i);
    });
    return out;
  });
  const pages = $derived(Math.max(1, Math.ceil(matches.length / ROWS)));
  const current = $derived(Math.min(page, pages - 1));
  const rows = $derived(matches.slice(current * ROWS, (current + 1) * ROWS));

  const have = $derived(
    new Set(Array.isArray(points) ? points.map((p) => (object(p) ? String(p.address ?? '') : '')) : []),
  );
  const chosen = $derived([...ticked].filter((i) => !have.has(nodes[i]!.address)));

  function add() {
    if (!chosen.length) return;
    const own = Array.isArray(points) ? (points as unknown[]) : [];
    const taken = new Set(own.map((p) => (object(p) ? String(p.path ?? '') : '')));
    const fresh = chosen
      .sort((a, b) => a - b)
      .map((i) => {
        const n = nodes[i]!;
        return { path: nodePath(n.name, taken), address: n.address, type: n.data_type ?? type };
      });
    ticked.clear();
    added = fresh.length;
    onchange([...own, ...fresh]);
  }

  /** What is typed or ticked here is not part of the form until it changes the points. */
  const quiet = (event: Event) => event.stopPropagation();
  const noSend = (event: KeyboardEvent) => {
    if (event.key === 'Enter') event.preventDefault();
  };
</script>

<p class="soft">{t('browse_note')}</p>
<div class="acts">
  <button
    class="b"
    type="button"
    aria-disabled={probe.busy}
    onclick={() => {
      if (probe.busy) return;
      reset();
      probe.run(draft, '/api/config/browse');
    }}>{t('browse')}</button
  >
</div>
<p role="status">
  {probe.busy
    ? t('browse_running')
    : added
      ? t('browse_added', { n: String(added) })
      : probe.done
        ? nodes.length
          ? t('browse_found', { n: String(nodes.length) })
          : t('browse_empty')
        : ''}
</p>
{#if probe.failed}<p class="f" role="alert"><Mark state="fault" />{probe.failed()}</p>{/if}
{#if nodes.length}
  <div class="nodes" oninput={quiet} onchange={quiet}>
    <div class="field">
      <label for="browse-filter">{t('browse_filter')}</label>
      <input
        id="browse-filter"
        autocomplete="off"
        spellcheck="false"
        value={query}
        onkeydown={noSend}
        oninput={(e) => {
          query = e.currentTarget.value;
          page = 0;
        }}
      />
    </div>
    <p role="status">
      {t('points_shown', {
        from: String(rows.length ? current * ROWS + 1 : 0),
        to: String(current * ROWS + rows.length),
        n: String(matches.length),
        all: String(nodes.length),
      })}
    </p>
    {#if pages > 1}
      <div class="acts">
        <button
          class="b"
          type="button"
          aria-disabled={current === 0}
          onclick={() => (page = Math.max(0, current - 1))}>{t('points_previous')}</button
        >
        <button
          class="b"
          type="button"
          aria-disabled={current === pages - 1}
          onclick={() => (page = Math.min(pages - 1, current + 1))}>{t('points_next')}</button
        >
      </div>
    {/if}
    <ul>
      {#each rows as i (i)}
        <li>
          <label>
            <input
              type="checkbox"
              checked={ticked.has(i) && !have.has(nodes[i]!.address)}
              disabled={have.has(nodes[i]!.address)}
              onkeydown={noSend}
              onchange={(e) => (e.currentTarget.checked ? ticked.add(i) : ticked.delete(i))}
            />
            <bdi>{plain(nodes[i]!.name)}</bdi>
            <bdi class="m soft">{plain(nodes[i]!.address)}</bdi>
            {#if have.has(nodes[i]!.address)}<span class="soft">{t('browse_have')}</span>{/if}
          </label>
        </li>
      {/each}
    </ul>
    <div class="field">
      <label for="browse-type">{t('browse_type')}</label>
      <input
        id="browse-type"
        class="m"
        autocomplete="off"
        spellcheck="false"
        bind:value={type}
        onkeydown={noSend}
      />
    </div>
    <div class="acts">
      <button class="b" type="button" aria-disabled={!chosen.length} onclick={add}
        >{t('browse_add', { n: String(chosen.length) })}</button
      >
    </div>
  </div>
{/if}

<style>
  .nodes {
    display: grid;
    gap: 12px;
    max-width: 66ch;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 10px;
    min-height: 32px;
  }
  li input {
    width: 18px;
    min-height: 18px;
  }
</style>
