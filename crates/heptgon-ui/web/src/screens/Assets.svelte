<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import Notice from '../components/Notice.svelte';
  import Topic from '../components/Topic.svelte';
  import { hasTopics } from '../lib/connections';
  import { formatNumber, moment, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { explain } from '../lib/health';
  import { count, t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import { search, tree, type Branch } from '../lib/tree';

  /** Children of a branch that are shown at first, and added with each step. */
  const STEP = 200;
  /** Up to this many branches below them, the top ones are open at the start. */
  const SMALL = 40;

  const top = $derived(gateway.config && tree(gateway.config));
  const topics = $derived(!!gateway.status && hasTopics(gateway.status, gateway.config));

  /** The open branches, with the number of children they show. */
  const open = new SvelteMap<string, number>();
  let started = false;
  $effect.pre(() => {
    if (!top || started) return;
    started = true;
    const below = top.reduce((sum, b) => sum + b.branches.length + b.points.length, top.length);
    if (below <= SMALL) for (const b of top) open.set(b.key, STEP);
  });

  let typed = $state('');
  const needle = $derived(typed.trim());
  const found = $derived(top && needle ? search(top, needle) : undefined);
  const total = $derived((found ?? []).reduce((sum, b) => sum + b.total, 0));

  /** What is open while searching: the found branches, as far as `STEP` rows go. */
  const unfolded = $derived.by(() => {
    void needle;
    const map = new SvelteMap<string, number>();
    let rows = STEP;
    const unfold = (branches: Branch[]) => {
      for (const branch of branches.slice(0, STEP)) {
        if (rows <= 0) return;
        map.set(branch.key, STEP);
        rows -= branch.branches.length ? 1 : Math.min(branch.points.length, STEP) + 1;
        unfold(branch.branches);
      }
    };
    untrack(() => unfold(found ?? []));
    return map;
  });
  const view = $derived(needle ? unfolded : open);

  function toggle({ key }: Branch) {
    if (!view.delete(key)) view.set(key, STEP);
  }

  async function more(key: string, list: Element) {
    const shown = view.get(key) ?? STEP;
    view.set(key, shown + STEP);
    await tick();
    // The button moves away or is gone.
    list.children[shown]?.querySelector<HTMLElement>('a, button')?.focus();
  }
</script>

{#snippet rest(key: string, shown: number, all: number)}
  {#if all > shown}
    <li>
      <button
        class="l"
        type="button"
        onclick={(e) => more(key, e.currentTarget.closest('ul')!)}
        >{t('show_more', { n: formatNumber(Math.min(STEP, all - shown), prefs.lang) })}</button
      >
    </li>
  {/if}
{/snippet}

{#snippet level(branches: Branch[], key: string, shown: number)}
  {#each branches.slice(0, shown) as branch (branch.key)}
    {const isOpen = $derived(view.get(branch.key))}
    <li>
      <button class="branch" type="button" aria-expanded={!!isOpen} onclick={() => toggle(branch)}>
        <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M4 1.5 8.5 6 4 10.5" /></svg>
        <bdi class="m">{plain(branch.name)}</bdi>
        <span class="soft n">{count(prefs.lang, 'n_points', branch.total)}</span>
      </button>
      {#if isOpen}
        <ul>
          <!-- An asset has points, a level above it has branches. -->
          {#if branch.branches.length}{@render level(branch.branches, branch.key, isOpen)}
          {:else}
            {#each branch.points.slice(0, isOpen) as point (`${point.connection} ${point.path}`)}
              <li class="point">
                <a class="l m" href={connectionHash(point.connection, point.path)}
                  ><bdi>{plain(point.path)}</bdi></a
                >
                {#if topics && point.topic}
                  <Topic topic={point.topic} label={t('copy_topic_of', { point: plain(point.path) })} />
                {/if}
              </li>
            {/each}
            {@render rest(branch.key, isOpen, branch.points.length)}
          {/if}
        </ul>
      {/if}
    </li>
  {/each}
  {@render rest(key, shown, branches.length)}
{/snippet}

<h1>{t('nav_assets')}</h1>
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if gateway.configError && !gateway.down}
  {const { what, check } = $derived(explain(gateway.configError, prefs.lang))}
  <p>{what} {check}</p>
{/if}
{#if !top}
  {#if !gateway.down && !gateway.configError}<p>{t('loading')}</p>{/if}
{:else}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status!.now, prefs.lang) })}</p>
    {/if}
    {#if top.length}
      {#if !topics}<p class="none">{t('no_topics')}</p>{/if}
      <div class="find">
        <label class="field">{t('find_asset')}<input type="search" maxlength="256" bind:value={typed} /></label>
        <p role="status">{needle ? (total ? count(prefs.lang, 'n_points', total) : t('find_nothing')) : ''}</p>
      </div>
      <ul class="tree">{@render level(found ?? top, '', view.get('') ?? STEP)}</ul>
    {:else}
      <p>{t('title_no_connections')}. {t('add_to_config')}</p>
    {/if}
  </div>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .seen {
    margin-top: 18px;
  }
  .find {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px 24px;
    margin-bottom: 18px;
  }
  .none {
    margin-bottom: 18px;
    max-width: 66ch;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .tree {
    background: var(--plate);
    border-top: 1px solid var(--rule);
  }
  li ul {
    margin-inline-start: 17px;
    border-inline-start: 1px solid var(--rule);
  }
  .branch {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 12px;
    width: 100%;
    min-height: 44px;
    padding: 9px 12px;
    border: 0;
    border-bottom: 1px solid var(--rule);
    background: none;
    text-align: start;
    font-weight: 600;
    cursor: pointer;
  }
  .branch:hover bdi {
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  .branch .soft {
    font-weight: 400;
  }
  svg {
    width: 12px;
    height: 12px;
    flex: none;
  }
  [aria-expanded='true'] svg {
    rotate: 90deg;
  }
  path {
    fill: none;
    stroke: var(--act);
    stroke-width: 2;
  }
  .point {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 2fr) auto;
    align-items: center;
    gap: 4px 20px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--rule);
  }
  li > .l {
    display: inline-flex;
    align-items: center;
    min-height: 44px;
  }
  li:not(.point) > .l {
    margin-inline-start: 12px;
  }
  @media (max-width: 900px) {
    .point {
      grid-template-columns: minmax(0, 1fr) auto;
    }
    .point > a {
      grid-column: 1/-1;
      justify-self: start;
    }
    li ul {
      margin-inline-start: 9px;
    }
  }
</style>
