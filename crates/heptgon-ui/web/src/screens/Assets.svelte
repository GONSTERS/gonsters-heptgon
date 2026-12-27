<script lang="ts">
  import { untrack } from 'svelte';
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
  import { assetPoints, pages, windows, type AssetPoint } from '../lib/assets';
  import type { ConnectionValues, PointValue } from '../lib/types';

  /** For one answer, and until the last one counts as old. */
  const LIMIT = 10_000;

  let typed = $state('');
  let page = $state(0);
  let selected = $state('');
  let table = $state<HTMLTableElement>();

  const all = $derived(gateway.config && assetPoints(gateway.config));
  const topics = $derived(!!gateway.status && hasTopics(gateway.status, gateway.config));
  const needle = $derived(typed.trim().toLowerCase());
  const matches = $derived(
    (all ?? []).filter((p) => !needle || `${p.asset}/${p.path}`.toLowerCase().includes(needle)),
  );
  const split = $derived(pages(matches));
  const current = $derived(Math.min(page, split.length - 1));
  const rows = $derived(split[current] ?? []);
  const before = $derived(split.slice(0, current).reduce((sum, p) => sum + p.length, 0));

  const keyOf = (p: AssetPoint) => `${p.connection}\n${p.path}`;
  const chosen = $derived(rows.find((p) => keyOf(p) === selected));

  type Read = { value: PointValue; now: string; at: number; history?: History };
  let read = $state.raw(new Map<string, Read>());

  // What is asked for changes only with the rows, not with each new status.
  const asked = $derived(JSON.stringify(windows(rows)));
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

  const range = () =>
    t('assets_shown', {
      from: formatNumber(rows.length ? before + 1 : 0, prefs.lang),
      to: formatNumber(before + rows.length, prefs.lang),
      n: formatNumber(matches.length, prefs.lang),
    });

  function pick(event: MouseEvent, p: AssetPoint) {
    if (!(event.target as Element).closest('a, button')) selected = keyOf(p);
  }

  function close() {
    table?.querySelector<HTMLElement>('[aria-pressed=true]')?.focus();
    selected = '';
  }

  function turn(to: number) {
    page = Math.max(0, Math.min(to, split.length - 1));
    selected = '';
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && chosen && close()} />

<h1>{t('nav_assets')}</h1>
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if gateway.configError && !gateway.down}
  {const { what, check } = $derived(explain(gateway.configError, prefs.lang))}
  <p>{what} {check}</p>
{/if}
{#if !all}
  {#if !gateway.down && !gateway.configError}<p>{t('loading')}</p>{/if}
{:else if !all.length}
  <p>{t('title_no_connections')}. {t('add_to_config')}</p>
{:else}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status!.now, prefs.lang) })}</p>
    {/if}
    {#if !topics}<p class="none">{t('no_topics')}</p>{/if}
    <div class="find">
      <label class="field"
        >{t('find_asset')}<input
          type="search"
          maxlength="256"
          value={typed}
          oninput={(e) => {
            typed = e.currentTarget.value;
            page = 0;
          }}
        /></label
      >
      <p class="n" role="status">{matches.length ? range() : t('find_nothing')}</p>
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
          <table class="stack" bind:this={table}>
            <thead>
              <tr>
                <th>{t('point')}</th>
                <th class="num">{t('value')}</th>
                <th>{t('unit')}</th>
                <th>{t('quality')}</th>
              </tr>
            </thead>
            <tbody>
              {#each rows as p, i (keyOf(p))}
                {const r = $derived(read.get(keyOf(p)))}
                {#if i === 0 || rows[i - 1]!.asset !== p.asset}
                  <tr class="group"><th scope="rowgroup" colspan="4" class="m"><bdi>{plain(p.asset)}</bdi></th></tr>
                {/if}
                <!-- The button in the row does the same from the keyboard. -->
                <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
                <tr class="point" aria-selected={chosen ? selected === keyOf(p) : undefined} onclick={(e) => pick(e, p)}>
                  <td>
                    <button
                      class="l m"
                      type="button"
                      aria-pressed={selected === keyOf(p)}
                      onclick={() => (selected = selected === keyOf(p) ? '' : keyOf(p))}><bdi>{plain(p.path)}</bdi></button
                    >
                  </td>
                  <td class={['num m', r && isNumber(r.value.data_type) ? 'number' : 'text']}>{r ? formatValue(r.value, prefs.lang) : '–'}</td>
                  <td class="unit">{plain(r?.value.unit ?? '')}</td>
                  <td class={['quality', r && !isNow(p, r) && r.value.quality && r.value.quality !== 'good' && 'w']}>
                    {r ? qualityText(r.value, isNow(p, r), prefs.lang) : ''}
                  </td>
                </tr>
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
              <p><Mark state={isNow(chosen, r) ? 'ok' : 'warn'} />{qualityText(r.value, isNow(chosen, r), prefs.lang)}</p>
              {#if r.history}<Sparkline history={r.history} />{/if}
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
            {#if topics && chosen.topic}
              <Topic topic={chosen.topic} label={t('copy_topic_of', { point: plain(chosen.path) })} />
            {/if}
            <div class="acts">
              <a class="b" href={connectionHash(chosen.connection, chosen.path)}>{t('open_in_connection')}</a>
              <button class="l" type="button" onclick={close}>{t('close')}</button>
            </div>
          </section>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .seen,
  .none {
    margin-bottom: 18px;
    max-width: 66ch;
  }
  .find {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px 24px;
    margin-bottom: 12px;
  }
  .find .field {
    flex: 0 1 340px;
  }
  .group th {
    color: var(--ink);
    background: var(--field);
  }
  td.number {
    white-space: nowrap;
  }
  td.unit {
    overflow-wrap: normal;
  }
  /* `td.num` does not wrap, and a text has to. */
  td.num.text {
    max-width: 32ch;
    white-space: normal;
  }
  @media (max-width: 760px) {
    /* The point and its value on one line, unit and quality below. */
    tr.point {
      grid-template-columns: minmax(0, 1fr) auto;
      column-gap: 12px;
    }
    td.num.text {
      grid-column: 1/-1;
      text-align: start;
      max-width: none;
    }
  }
  .big {
    font-size: 24px;
    font-weight: 600;
  }
</style>
