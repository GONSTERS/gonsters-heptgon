<script lang="ts">
  import { untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import Sparkline from '../components/Sparkline.svelte';
  import Topic from '../components/Topic.svelte';
  import { get } from '../lib/api';
  import { hasTopics } from '../lib/connections';
  import { age, formatNumber, formatValue, isNumber, moment, plain, shortAge } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { explain } from '../lib/health';
  import { isGood, remember, type History } from '../lib/history';
  import { t } from '../lib/i18n';
  import { poll } from '../lib/poll';
  import { prefs } from '../lib/prefs.svelte';
  import { qualityText } from '../lib/quality';
  import { connectionHash } from '../lib/route';
  import { filter, hierarchy, keys, pages, rows as flat, windows, type AssetPoint, type Node } from '../lib/assets';
  import type { ConnectionValues, PointValue } from '../lib/types';

  /** For one answer, and until the last one counts as old. */
  const LIMIT = 10_000;

  /** Up to this many points the whole tree is open at the start. */
  const SMALL = 200;

  let typed = $state('');
  let page = $state(0);
  let selected = $state('');

  const top = $derived(gateway.config && hierarchy(gateway.config));
  const topics = $derived(!!gateway.status && hasTopics(gateway.status, gateway.config));
  const needle = $derived(typed.trim().toLowerCase());
  const matches = $derived(top && needle ? filter(top, needle) : (top ?? []));
  const found = $derived(matches.reduce((sum, n) => sum + n.total, 0));

  const open = new SvelteSet<string>();
  let started = false;
  $effect.pre(() => {
    if (!top?.length || started) return;
    started = true;
    const all = top.reduce((sum, n) => sum + n.total, 0);
    for (const key of keys(top, all <= SMALL ? Infinity : 2)) open.add(key);
  });
  /** While searching, everything that was found is open. */
  const shownOpen = $derived(needle ? new Set(keys(matches)) : open);

  const split = $derived(pages(flat(matches, shownOpen)));
  const current = $derived(Math.max(0, Math.min(page, split.length - 1)));
  const rows = $derived(split[current] ?? []);
  const points = $derived(rows.flatMap((r) => r.point ?? []));

  const keyOf = (p: AssetPoint) => `${p.connection}\n${p.path}`;
  const chosen = $derived(points.find((p) => keyOf(p) === selected) ?? points[0]);

  /** One sign for each level, as a picture beside its name. */
  const ICONS = {
    enterprise: 'M2.5 14V2.5h7V14M9.5 6.5h4V14M1 14h14M5 5h2M5 8h2M5 11h2',
    site: 'M1.5 14V6.5L6 9V6.5L10.5 9V2.5h3V14z',
    area: 'M2.5 2.5h11v11h-11zM2.5 8h11',
    line: 'M5.5 8h5M5.5 8a2 2 0 1 1-4 0a2 2 0 1 1 4 0M14.5 8a2 2 0 1 1-4 0a2 2 0 1 1 4 0',
    asset: 'M8 1.5l5.5 3v7L8 14.5l-5.5-3v-7zM2.5 4.5L8 7.5l5.5-3M8 7.5v7',
    dataset: 'M1.5 3.5h4l1.5 2h7.5v7h-13z',
    point: 'M10.5 8a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0',
  };

  type Read = { value: PointValue; now: string; at: number; history?: History };
  let read = $state.raw(new Map<string, Read>());

  // What is asked for changes only with the rows, not with each new status.
  const asked = $derived(JSON.stringify(windows(points)));
  $effect(() => {
    const wanted = JSON.parse(asked) as ReturnType<typeof windows>;
    if (!wanted.length) return;
    const task = poll(async () => {
      const next = new Map(untrack(() => read));
      let failed: unknown;
      // One after the other: the gateway answers only a few requests at once.
      for (const { connection, offset, limit } of wanted) {
        try {
          const query = new URLSearchParams({ q: '', offset: String(offset), limit: String(limit) });
          const answer = await get<ConnectionValues>(
            `/api/connections/${encodeURIComponent(connection)}/values?${query}`,
            LIMIT,
          );
          const old = new Map(
            answer.values.flatMap((v) => {
              const h = next.get(`${connection}\n${v.point}`)?.history;
              return h ? [[v.point, h] as const] : [];
            }),
          );
          const now = untrack(() => isLive(connection));
          const histories = remember(old, answer, now, false);
          for (const value of answer.values) {
            next.set(`${connection}\n${value.point}`, {
              value,
              now: answer.now,
              at: Date.now(),
              history: histories.get(value.point),
            });
          }
        } catch (e) {
          failed = e;
        }
      }
      read = next;
      if (failed) throw failed;
    }, 2000);
    return () => task.stop();
  });

  function isLive(connection: string): boolean {
    const state = gateway.status?.connections.find((c) => c.id === connection)?.state;
    return !gateway.old && (state === 'online' || state === 'degraded');
  }

  /** Whether a good value is how things are now. Looks at the time again with each status. */
  function isNow(p: AssetPoint, r: Read): boolean {
    void gateway.status;
    return isLive(p.connection) && Date.now() - r.at < LIMIT && isGood(r.value, r.now);
  }

  /** Points below a node whose value is not good, as far as they were read. */
  function problems(node: Node): number {
    return (
      node.points.filter((p) => {
        const r = read.get(keyOf(p));
        return r?.value.quality && r.value.quality !== 'good';
      }).length + node.nodes.reduce((sum, n) => sum + problems(n), 0)
    );
  }

  function toggle(key: string) {
    if (!open.delete(key)) open.add(key);
  }

  function pick(event: MouseEvent, p: AssetPoint) {
    if (!(event.target as Element).closest('a, button')) selected = keyOf(p);
  }

  function turn(to: number) {
    page = Math.max(0, Math.min(to, split.length - 1));
    selected = '';
  }
</script>

{#snippet icon(kind: keyof typeof ICONS)}
  <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d={ICONS[kind]} /></svg>
{/snippet}

<div class="top">
  <div>
    <h1>{t('nav_assets')}</h1>
    <p class="soft">{t('assets_about')}</p>
  </div>
  {#if top?.length}
    <div class="acts">
      <button class="b" type="button" onclick={() => keys(top!).forEach((k) => open.add(k))}>{t('open_all')}</button>
      <button class="b" type="button" onclick={() => open.clear()}>{t('close_all')}</button>
    </div>
  {/if}
</div>
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if gateway.configError && !gateway.down}
  {const { what, check } = $derived(explain(gateway.configError, prefs.lang))}
  <p>{what} {check}</p>
{/if}
{#if !top}
  {#if !gateway.down && !gateway.configError}<p>{t('loading')}</p>{/if}
{:else if !top.length}
  <p>{t('title_no_connections')}. {t('add_to_config')}</p>
{:else}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status!.now, prefs.lang) })}</p>
    {/if}
    {#if !topics}<p class="none">{t('no_topics')}</p>{/if}
    <div class="find">
      <label class="field"
        ><span class="unseen">{t('find_asset')}</span><input
          type="search"
          maxlength="256"
          placeholder={t('find_asset')}
          value={typed}
          oninput={(e) => {
            typed = e.currentTarget.value;
            page = 0;
          }}
        /></label
      >
      <p class="n soft count" role="status">
        {found ? t('n_points', { n: formatNumber(found, prefs.lang) }) : t('find_nothing')}
      </p>
      {#if split.length > 1}
        <div class="acts">
          <button class="b" type="button" aria-disabled={current === 0} onclick={() => turn(current - 1)}>
            {t('points_previous')}
          </button>
          <button class="b" type="button" aria-disabled={current === split.length - 1} onclick={() => turn(current + 1)}>
            {t('points_next')}
          </button>
        </div>
      {/if}
    </div>
    {#if rows.length}
      <div class={['split', chosen && 'open']}>
        <div class="scroll">
          <table class="stack">
            <thead>
              <tr>
                <th>{t('name')}</th>
                <th class="num">{t('value')}</th>
                <th>{t('unit')}</th>
                <th>{t('quality')}</th>
                <th>{t('trend')}</th>
              </tr>
            </thead>
            <tbody>
              {#each rows as row (row.node ? row.node.key : keyOf(row.point))}
                {#if row.node}
                  {const node = $derived(row.node!)}
                  {const bad = $derived(problems(node))}
                  <tr class="branch">
                    <td class="name">
                      <div class="node">
                        {#each { length: row.depth }, i (i)}<span class="guide"></span>{/each}
                        <button
                          type="button"
                          class="twist"
                          aria-expanded={shownOpen.has(node.key)}
                          disabled={!!needle}
                          onclick={() => toggle(node.key)}>{@render icon(node.kind)}<bdi>{plain(node.name)}</bdi></button
                        >
                        <span class="level">{t(`level_${node.kind}`)}</span>
                      </div>
                    </td>
                    <td class="num m total">{t('n_points', { n: formatNumber(node.total, prefs.lang) })}</td>
                    <td class="unit"></td>
                    <td class="quality">
                      {#if bad}<span class="w"><Mark state="warn" />{t('n_problems', { n: formatNumber(bad, prefs.lang) })}</span>{/if}
                    </td>
                    <td class="trend"></td>
                  </tr>
                {:else}
                  {const p = $derived(row.point!)}
                  {const r = $derived(read.get(keyOf(p)))}
                  {const now = $derived(!!r && isNow(p, r))}
                  <!-- The button in the row does the same from the keyboard. -->
                  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
                  <tr class="point" aria-selected={chosen === p} onclick={(e) => pick(e, p)}>
                    <td class="name">
                      <div class="node">
                        {#each { length: row.depth }, i (i)}<span class="guide"></span>{/each}
                        <button
                          class="leaf m"
                          type="button"
                          aria-pressed={chosen === p}
                          onclick={() => (selected = keyOf(p))}>{@render icon('point')}<bdi>{plain(p.name)}</bdi></button
                        >
                      </div>
                    </td>
                    <td class={['num m', r && isNumber(r.value.data_type) ? 'number' : 'text']}>{r ? formatValue(r.value, prefs.lang) : '–'}</td>
                    <td class="unit">{plain(r?.value.unit ?? '')}</td>
                    <td class="quality">
                      {#if r}
                        <span class={{ w: !now && r.value.quality && r.value.quality !== 'good', 'ok-dot': now }}
                          >{#if !now && r.value.quality && r.value.quality !== 'good'}<Mark state={r.value.quality === 'bad' ? 'fault' : 'warn'} />{/if}{qualityText(r.value, now, prefs.lang)}</span
                        >
                      {/if}
                    </td>
                    <td class="trend">{#if r?.history}<Sparkline history={r.history} />{/if}</td>
                  </tr>
                {/if}
              {/each}
            </tbody>
          </table>
        </div>
        {#if chosen}
          {const r = $derived(read.get(keyOf(chosen!)))}
          <section class="panel-side" aria-labelledby="chosen">
            <h2 id="chosen" class="m"><bdi>{plain(chosen.path)}</bdi></h2>
            {#if r}
              <p class="big m">
                {formatValue(r.value, prefs.lang)}
                <span class="soft">{plain(r.value.unit ?? '')}</span>
              </p>
              <p><span class={{ 'ok-dot': isNow(chosen, r) }}>{#if !isNow(chosen, r)}<Mark state="warn" />{/if}{qualityText(r.value, isNow(chosen, r), prefs.lang)}</span></p>
              {#if r.history}<div class="chart"><Sparkline history={r.history} /></div>{/if}
            {/if}
            <dl>
              <dt>{t('asset')}</dt>
              <dd class="m"><bdi>{plain(chosen.asset)}</bdi></dd>
              {#if r}
                <dt>{t('age')}</dt>
                <dd class="n">{r.value.value_ts ? shortAge(age(r.value.value_ts, r.now), prefs.lang) : '–'}</dd>
                <dt>{t('device_address')}</dt>
                <dd class="m"><bdi>{plain(r.value.address)}</bdi></dd>
              {/if}
            </dl>
            <div class="acts">
              {#if topics && chosen.topic}
                <span class="whole"><Topic topic={chosen.topic} label={t('copy_topic_of', { point: plain(chosen.path) })} /></span>
              {/if}
              <a class="b" href={connectionHash(chosen.connection, chosen.path)}>{t('open_in_connection')}</a>
            </div>
          </section>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .seen,
  .none {
    margin-bottom: 18px;
    max-width: 66ch;
  }
  .find {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px 16px;
    margin-bottom: 12px;
  }
  .find .field {
    flex: 0 1 300px;
  }
  .count {
    margin-inline-start: auto;
  }
  td {
    height: 33px;
    padding-block: 0;
  }
  .name {
    padding-inline-start: 8px;
  }
  /* One line per level along the whole height, so the eye can follow the parents. */
  .node {
    display: flex;
    align-items: stretch;
    gap: 6px;
    min-height: 33px;
  }
  .guide {
    flex: none;
    width: 14px;
    margin-inline-start: 7px;
    border-inline-start: 1px solid var(--line2);
  }
  .node button {
    align-self: center;
    border: 0;
    background: none;
    min-height: 24px;
    padding: 0;
    text-align: start;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .twist {
    display: flex;
    align-items: center;
    gap: 9px;
    font-weight: 700;
  }
  .twist::before {
    content: '';
    flex: none;
    width: 6px;
    height: 6px;
    margin-inline-start: 4px;
    border-right: 1.6px solid var(--soft);
    border-bottom: 1.6px solid var(--soft);
    rotate: -45deg;
  }
  .twist[aria-expanded='true']::before {
    rotate: 45deg;
  }
  .twist:disabled {
    cursor: default;
  }
  .leaf {
    display: flex;
    align-items: center;
    gap: 9px;
    margin-inline-start: 19px;
  }
  .icon {
    flex: none;
    width: 16px;
    height: 16px;
    fill: none;
    stroke: var(--soft);
    stroke-width: 1.4;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .level {
    align-self: center;
    font-size: 11px;
    color: var(--soft);
  }
  .total {
    color: var(--soft);
  }
  td.number {
    white-space: nowrap;
  }
  td.unit {
    overflow-wrap: normal;
  }
  /* `td.num` does not wrap, and a text has to. */
  td.num.text {
    max-width: 24ch;
    white-space: normal;
  }
  .trend {
    width: 96px;
  }
  .trend :global(svg) {
    width: 80px;
    height: 20px;
  }
  .trend :global(path),
  .chart :global(path) {
    stroke: var(--act);
  }
  .chart :global(svg) {
    width: 100%;
    height: 56px;
  }
  @media (max-width: 760px) {
    /* The name on one line, value and unit, then quality. */
    .stack tbody tr {
      grid-template-columns: minmax(0, 1fr) auto;
      column-gap: 8px;
      padding-block: 2px;
    }
    td {
      height: auto;
    }
    .name,
    .quality {
      grid-column: 1/-1;
    }
    td.num {
      text-align: start;
      max-width: none;
    }
    .branch .unit,
    .branch .total,
    .trend {
      display: none;
    }
    .guide {
      width: 6px;
    }
  }
  .whole {
    flex-basis: 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
  }
  .big {
    font-size: 28px;
    font-weight: 600;
  }
</style>
