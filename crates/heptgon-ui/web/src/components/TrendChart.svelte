<script lang="ts">
  import { formatNumber } from '../lib/format';
  import { line, type History } from '../lib/history';
  import { t } from '../lib/i18n';
  import type { Lang } from '../lib/prefs.svelte';

  const WIDTH = 600;
  const HEIGHT = 120;

  /** What the page saw of one point, with the range and the times of what is drawn. */
  let { history, lang }: { history: History; lang: Lang } = $props();

  const values = $derived(history.points.map((p) => p.n));
  const low = $derived(formatNumber(Math.min(...values), lang));
  const high = $derived(formatNumber(Math.max(...values), lang));
  const time = (at: number) => new Date(at).toLocaleTimeString(lang, { hourCycle: 'h23' });
  const from = $derived(time(history.points[0]!.t));
  const to = $derived(time(history.points.at(-1)!.t));
</script>

<figure>
  <div class="range m" aria-hidden="true"><span>{high}</span><span>{low}</span></div>
  <svg
    viewBox="0 0 {WIDTH} {HEIGHT}"
    preserveAspectRatio="none"
    role="img"
    aria-label={t('trend_label', { from, to, low, high })}
  >
    <path d={line(history.points, WIDTH, HEIGHT)} />
  </svg>
  <div class="times m" aria-hidden="true"><span>{from}</span><span>{to}</span></div>
</figure>

<style>
  figure {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 2px 10px;
    margin: 4px 0 14px;
    max-width: 700px;
  }
  .range {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    align-items: end;
    color: var(--soft);
  }
  .times {
    grid-column: 2;
    display: flex;
    justify-content: space-between;
    color: var(--soft);
  }
  svg {
    width: 100%;
    height: 120px;
    border-block: 1px solid var(--rule);
    overflow: visible;
  }
  path {
    fill: none;
    stroke: var(--pipe);
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
    vector-effect: non-scaling-stroke;
  }
</style>
