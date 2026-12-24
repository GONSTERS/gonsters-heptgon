<script lang="ts">
  import { tick } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import { reasonText } from '../lib/connections';
  import { age, clock, formatValue, isNumber, plain, shortAge } from '../lib/format';
  import { isGood, type History } from '../lib/history';
  import { t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import type { ConnectionValues, PointValue } from '../lib/types';
  import Mark from './Mark.svelte';
  import PointDetails from './PointDetails.svelte';
  import Sparkline from './Sparkline.svelte';

  type Props = {
    page: ConnectionValues;
    histories: ReadonlyMap<string, History>;
    /** Time of the first answer in `histories`. */
    since: string;
    /** Whether good values are how things are now: the connection is online and the answer is new. */
    current: boolean;
    /** No new answer comes, so an age would stand still. */
    old: boolean;
    topics: boolean;
  };
  let { page, histories, since, current, old, topics }: Props = $props();

  // The same width as in the style below.
  const phone = new MediaQuery('max-width: 760px', false);
  /** Rows of a table that is seen together with the details below it. */
  const FEW = 10;
  let table: HTMLTableElement;
  let below = $state<HTMLElement>();
  let selected = $state('');
  let height = $state(0);
  const chosen = $derived(page.values.find((p) => p.point === selected));
  const long = $derived(page.values.length > FEW);

  const isNow = (p: PointValue) => current && isGood(p, page.now);

  async function select(point: string, button: HTMLElement) {
    selected = selected === point ? '' : point;
    await tick();
    if (!selected) return;
    // The row last: it matters more, and the details can cover the lower end of a long table.
    for (const e of [below, button]) e?.scrollIntoView({ block: 'nearest' });
  }

  function close() {
    table.querySelector<HTMLElement>('[aria-pressed=true]')?.focus();
    selected = '';
  }

  /** NaN if nobody knows. */
  const ageOf = ({ value_ts: ts }: PointValue) => (ts ? age(ts, page.now) : NaN);
  /** Whether the time of the value stands there instead of its age. */
  const isTime = (p: PointValue) => old && !Number.isNaN(ageOf(p));

  function ageText(p: PointValue): string {
    if (isTime(p)) return t('value_from', { time: clock(p.value_ts!, page.now, prefs.lang) });
    return shortAge(ageOf(p), prefs.lang);
  }

  function quality(p: PointValue): string {
    if (!p.quality) return t('not_read');
    if (p.quality === 'good') return t(isNow(p) ? 'quality_good' : 'quality_past');
    const known = p.quality === 'bad' || p.quality === 'uncertain';
    const word = known ? t(`quality_${p.quality as 'bad' | 'uncertain'}`) : plain(p.quality);
    return p.reason ? `${word}, ${reasonText(p.reason, prefs.lang)}` : word;
  }
</script>

{#snippet details(p: PointValue)}
  {#key p.point}
    <PointDetails {p} history={histories.get(p.point)} {since} now={page.now} {topics} {close} />
  {/key}
{/snippet}

<div class="scroll" style:--under="{chosen && long && !phone.current ? height : 0}px">
  <table class="stack" bind:this={table}>
    <thead>
      <tr>
        <th>{t('point')}</th>
        <th class="num">{t('value')}</th>
        <th class="unit"><span class="unseen">{t('unit')}</span></th>
        <th>{t('quality')}</th>
        <th class="num">{t('age')}</th>
        <th class="trend">{t('recent_values')}</th>
        <th>{t('device_address')}</th>
      </tr>
    </thead>
    <tbody>
      {#each page.values as p (p.point)}
        {const history = $derived(histories.get(p.point))}
        <tr class={{ past: !isNow(p), sel: selected === p.point }}>
          <td class="name">
            <button
              class="l m"
              type="button"
              aria-pressed={selected === p.point}
              onclick={(e) => select(p.point, e.currentTarget)}><bdi>{plain(p.point)}</bdi></button
            >
          </td>
          <td class={['val', { text: !isNumber(p.data_type) }]}><bdi>{formatValue(p, prefs.lang)}</bdi></td>
          <td class="unit"><bdi>{plain(p.unit ?? '')}</bdi></td>
          <td class="q">
            {#if p.quality === 'bad'}<span class="f"><Mark state="fault" />{quality(p)}</span>
            {:else if p.quality === 'uncertain'}<span class="w"><Mark state="warn" />{quality(p)}</span>
            {:else}{quality(p)}{/if}
          </td>
          <td class={['num n age', { time: isTime(p) }]}>{ageText(p)}</td>
          <td class="trend">{#if history && isNow(p)}<Sparkline {history} />{/if}</td>
          <td class="m adr"><bdi>{plain(p.address)}</bdi></td>
        </tr>
        {#if phone.current && chosen === p}
          <tr class="more"><td colspan="7">{@render details(p)}</td></tr>
        {/if}
      {/each}
    </tbody>
  </table>
</div>
{#if !chosen}<p class="soft pick">{t('pick_point')}</p>
{:else if !phone.current}
  <div class={['below', { long }]} bind:this={below} bind:offsetHeight={height}>{@render details(chosen)}</div>
{/if}

<style>
  /* The name, quality and address leave room for a number with all its digits at a width of 768 px. */
  .name {
    min-width: 9rem;
  }
  .name .l {
    /* So that the browser does not put a focused row behind the details. */
    scroll-margin-block: 60px calc(var(--under) + 14px);
  }
  .val {
    font-family: var(--mono);
    font-size: 17px;
    font-weight: 600;
    text-align: end;
    white-space: nowrap;
  }
  /* The details have the whole text. A number is never cut. */
  .text bdi,
  .unit bdi {
    display: inline-block;
    vertical-align: bottom;
    max-width: 28ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .unit bdi {
    max-width: 10ch;
  }
  .past .val {
    color: var(--soft);
    font-weight: 400;
  }
  .unit {
    padding-inline-start: 0;
    color: var(--soft);
  }
  .sel td {
    background: var(--add);
  }
  .q {
    min-width: 8rem;
  }
  /* A time with its date may take more than one line. */
  .time {
    white-space: normal;
    overflow-wrap: normal;
  }
  .adr {
    min-width: 5rem;
  }
  .pick {
    margin-top: 20px;
  }
  .below {
    margin-top: 8px;
  }
  /* A page can have 200 rows, so the details stay in sight. */
  .long {
    position: sticky;
    bottom: 0;
    margin: 0;
    max-height: 55vh;
    overflow-y: auto;
    padding: 12px 0 16px;
    background: var(--field);
    border-top: 1px solid var(--rule);
  }
  @media (max-width: 960px) {
    .trend {
      display: none;
    }
  }
  @media (max-width: 760px) {
    tr {
      grid-template-columns: minmax(38%, 1fr) auto min-content;
      column-gap: 6px;
    }
    .name {
      min-width: 0;
    }
    .val {
      white-space: normal;
    }
    .unit {
      align-self: center;
    }
    .q,
    .age {
      grid-row: 2;
      font-size: 15px;
    }
    .age {
      grid-column: 2/4;
      text-align: end;
    }
    .adr {
      display: none;
    }
    .text bdi,
    .unit bdi {
      max-width: 100%;
    }
    .sel,
    .sel td {
      background: var(--add);
    }
    .more td {
      grid-column: 1/-1;
    }
  }
</style>
