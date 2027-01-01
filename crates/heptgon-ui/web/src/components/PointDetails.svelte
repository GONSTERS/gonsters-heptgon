<script lang="ts">
  import { reasonText } from '../lib/connections';
  import { clock, formatValue, moment, plain } from '../lib/format';
  import type { History } from '../lib/history';
  import { t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import type { PointValue } from '../lib/types';
  import Topic from './Topic.svelte';
  import TrendChart from './TrendChart.svelte';

  type Props = {
    p: PointValue;
    history?: History;
    /** Since when the page has watched this point, and what time it is, both by the gateway's clock. */
    since: string;
    now: string;
    /** Whether an output publishes it under its topic. */
    topics: boolean;
    close: () => void;
  };
  let { p, history, since, now, topics, close }: Props = $props();

  const time = (ts: string | null, none: string) => (ts ? moment(ts, prefs.lang) : none);
  const say = (value: string) => formatValue({ ...p, value, truncated: false }, prefs.lang);
</script>

{#snippet row(label: string, value: string, code = false)}
  <div>
    <dt>{label}</dt>
    <dd class={{ m: code }}><bdi>{value}</bdi></dd>
  </div>
{/snippet}

<section class="details">
  <div class="head">
    <h2 class="m"><bdi>{plain(p.point)}</bdi></h2>
    <button class="l" type="button" onclick={close}>{t('close')}</button>
  </div>
  {#if history && history.points.length > 1}
    <h3>{t('trend')}</h3>
    <TrendChart {history} lang={prefs.lang} />
  {/if}
  <div class="under">
    <div>
      <h3>{t('published_as')}</h3>
      {#if topics}<div class="published"><Topic topic={p.topic} /></div>
      {:else}<p>{t('no_topic')}</p>{/if}
      <h3>{t('last_value')}</h3>
      <pre><bdi>{formatValue(p, prefs.lang)}</bdi>{#if p.unit}&nbsp;<bdi>{plain(p.unit)}</bdi>{/if}</pre>
      {#if p.truncated}<p class="soft">{t('value_cut')}</p>{/if}
    </div>
    <dl>
      {#if p.reason}{@render row(t('reason'), reasonText(p.reason, prefs.lang))}{/if}
      {@render row(t('value_received'), time(p.value_ts, '–'))}
      {@render row(t('source_time'), time(p.source_ts, p.value_ts ? t('no_source_time') : '–'))}
      {@render row(t('last_reading'), time(p.read_ts, t('not_read')))}
      {#if history}
        {@render row(
          t('extremes', { time: clock(since, now, prefs.lang) }),
          t('low_to_high', { low: say(history.low.value), high: say(history.high.value) }),
        )}
      {/if}
      {@render row(t('device_address'), plain(p.address), true)}
      {@render row(t('data_type'), plain(p.data_type), true)}
    </dl>
  </div>
</section>

<style>
  .head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: baseline;
    gap: 0 24px;
  }
  .head .l {
    min-height: 44px;
  }
  .under {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr);
    gap: 12px 40px;
  }
  h2 {
    font-size: 19px;
  }
  h3 {
    font-size: 16px;
    font-weight: 600;
    color: var(--soft);
  }
  .published {
    display: grid;
    justify-items: start;
    gap: 10px;
    margin: 4px 0 18px;
  }
  pre {
    margin: 6px 0;
    padding: 10px 14px;
    background: var(--well);
    border: 1px solid var(--rule);
    font: 15px/1.55 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  dl {
    margin: 0;
  }
  dl div {
    display: grid;
    grid-template-columns: min(15rem, 50%) minmax(0, 1fr);
    gap: 0 16px;
    padding: 3px 0;
  }
  dt {
    color: var(--soft);
  }
  dd {
    margin: 0;
    font-variant-numeric: tabular-nums lining-nums;
    overflow-wrap: anywhere;
  }
  @media (max-width: 900px) {
    .under {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
