<script lang="ts">
  import { age, formatNumber, plain, span } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { isSilent } from '../lib/health';
  import { count, t } from '../lib/i18n';
  import { parts, type Output, type Source } from '../lib/parts';
  import { pipes, type Box, type Line } from '../lib/pipes';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import type { Status } from '../lib/types';
  import Mark from './Mark.svelte';
  import Tank from './Tank.svelte';

  let { status }: { status: Status } = $props();

  const PROTOCOLS = new Map([
    ['sim', 'Simulator'],
    ['modbus', 'Modbus'],
    ['mqtt', 'MQTT'],
    ['opcua', 'OPC UA'],
    ['s7', 'S7'],
  ]);

  const drawn = $derived(parts(status, gateway.found, gateway.rates, gateway.old));

  function rate(id: string): string {
    const n = gateway.rates.perSecond(id);
    if (n === null) return '';
    return t('rate', { n: formatNumber(n >= 10 ? Math.round(n) : Math.round(n * 10) / 10, prefs.lang) });
  }

  function trouble({ connection, finding }: Source): string {
    if (finding?.kind === 'connection_degraded') {
      if (connection.state !== 'online') return t('node_degraded');
      const { good = 0, uncertain = 0, bad = 0 } = connection.points_now ?? {};
      if (!good && !uncertain) return t('node_all_bad');
      const [n, total] = [bad, connection.points].map((x) => formatNumber(x, prefs.lang));
      return t('node_some_bad', { n: n!, total: total! });
    }
    if (connection.state === 'stopped') return t('node_stopped');
    const code = finding?.code ?? gateway.rates.lastCode(connection.id);
    return t(isSilent(code) ? 'node_no_answer' : 'node_not_read');
  }

  /** How long a cut has lasted. */
  function lasts(part: Source | Output, stopped = false): string {
    if (!part.finding?.since || part.state !== 'fault') return '';
    const time = span(age(part.finding.since, status.now), prefs.lang);
    return t(stopped ? 'stopped_for' : 'down_for', { time });
  }

  let path: HTMLElement;
  let lines = $state.raw<Line[]>([]);

  function measure() {
    const corner = path.getBoundingClientRect();
    const boxes = (selector: string): Box[] =>
      [...path.querySelectorAll(selector)].map((e) => {
        const r = e.getBoundingClientRect();
        return {
          left: r.left - corner.left,
          right: r.right - corner.left,
          top: r.top - corner.top,
          middle: (r.top + r.bottom) / 2 - corner.top,
        };
      });
    const { sources, outputs } = drawn;
    const rates = sources.map((s) => gateway.rates.perSecond(s.connection.id));
    lines = pipes(
      boxes('.src').map((box, i) => ({ ...box, pipe: sources[i]!.pipe, rate: rates[i]! })),
      drawn.delivers,
      boxes('.vat'),
      boxes('.dst').map((box, i) => ({ ...box, pipe: outputs[i]!.pipe })),
    );
  }

  // After each answer, because new text can move what stands below it.
  $effect(measure);
  $effect(() => {
    const seen = new ResizeObserver(measure);
    for (const e of path.querySelectorAll('ul')) seen.observe(e);
    seen.observe(path);
    return () => seen.disconnect();
  });
</script>

<div id="path" bind:this={path}>
  <svg aria-hidden="true">
    {#each lines as { d, width, look }, i (i)}<path class={look} {d} stroke-width={width} />{/each}
  </svg>
  <h2 class={{ dry: !drawn.delivers }}>{t('machines')}</h2>
  <ul class={{ dry: !drawn.delivers }}>
    {#each drawn.sources as source (source.connection.id)}
      {const { connection, state, pipe } = $derived(source)}
      {const known = $derived(gateway.config?.connections.find((c) => c.id === connection.id))}
      <li class={['node', 'src', state, pipe]}>
        <div class="r">
          <a class="l" href={connectionHash(connection.id)}>{plain(connection.id)}</a>
          {#if state === 'ok'}<span class="n">{rate(connection.id)}</span>
          {:else}<span class={state === 'fault' ? 'f' : 'w'}><Mark {state} />{trouble(source)}</span>{/if}
        </div>
        <!-- The line keeps its place until the config is there. -->
        <p class="soft">
          {#if known}{PROTOCOLS.get(known.connector) ?? plain(known.connector)}
            <span class="m">{plain(known.asset)}</span>{:else}&nbsp;{/if}
        </p>
        {#if lasts(source)}<p>{lasts(source, connection.state === 'stopped')}</p>{/if}
      </li>
    {:else}
      <li class="none">{t('no_connections')}</li>
    {/each}
    {#if drawn.more}
      <li>
        <a class="l more" href="#connections">{count(prefs.lang, 'more_connections', drawn.more)}</a>
      </li>
    {/if}
  </ul>
  <h2 class={{ dry: !drawn.moves }}>{t('waiting_here')}</h2>
  <ul class={{ dry: !drawn.moves }}>
    {#each drawn.outputs as output (output.sink.id)}
      <Tank {output} dry={!drawn.delivers && output.pipe !== 'flow'} />
    {:else}
      <li class="none">{t('nothing_waits')}</li>
    {/each}
  </ul>
  <h2 class={{ dry: !drawn.moves }}>{t('nav_outputs')}</h2>
  <ul class={{ dry: !drawn.moves }}>
    {#each drawn.outputs as output (output.sink.id)}
      {const { sink, state, pipe } = $derived(output)}
      {const url = $derived(gateway.config?.sinks.find((s) => s.id === sink.id)?.url)}
      <li class={['node', 'dst', state, pipe]}>
        <div class="r">
          <a class="l" href="#outputs">{plain(sink.id)}</a>
          {#if state === 'ok'}<span>{t('connected')}</span>
          {:else}<span class={state === 'fault' ? 'f' : 'w'}
              ><Mark {state} />{t(sink.connected ? 'nothing_sent' : 'not_connected')}</span
            >{/if}
        </div>
        <p class="soft">
          {sink.kind === 'mqtt-sparkplug' ? 'Sparkplug B' : 'JSON'}
          {#if url}<span class="m">{plain(url.replace(/^\w+:\/\//, ''))}</span>{/if}
        </p>
        {#if lasts(output)}<p>{lasts(output)}</p>{/if}
        {#if state === 'warn'}<p>{t('waits_for_host')}</p>{/if}
      </li>
    {:else}
      <li class="none">{t('no_outputs')}</li>
    {/each}
  </ul>
</div>

<style>
  #path {
    position: relative;
    display: grid;
    grid-template-columns: minmax(250px, 1.1fr) minmax(170px, 0.8fr) minmax(210px, 1fr);
    grid-template-rows: auto 1fr;
    grid-auto-flow: column;
    column-gap: clamp(48px, 9vw, 140px);
  }
  #path > svg {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
    overflow: visible;
  }
  path {
    fill: none;
    stroke: var(--pipe);
  }
  .dashed {
    stroke-dasharray: 3 7;
  }
  .mark {
    stroke: var(--fault);
  }
  h2 {
    font-size: 16px;
    font-weight: 600;
    color: var(--soft);
    padding-bottom: 10px;
  }
  ul {
    display: flex;
    flex-direction: column;
    justify-content: space-around;
    gap: 14px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .node {
    background: var(--plate);
    border: 1px solid var(--rule);
    padding: 12px 14px;
    border-radius: 3px;
    position: relative;
  }
  .node.fault,
  .node.warn {
    border: 2px solid var(--fault);
    padding: 11px 13px;
  }
  .node.warn {
    border-color: var(--warn);
  }
  .r {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0 12px;
    align-items: baseline;
  }
  /* The whole node opens the page. */
  .node a::after {
    content: '';
    position: absolute;
    inset: 0;
  }
  .node p {
    font-size: 15px;
    line-height: 1.4;
  }
  .more {
    display: inline-flex;
    align-items: center;
    min-height: 44px;
  }
  .none {
    color: var(--soft);
    overflow-wrap: anywhere;
  }
  @media (max-width: 960px) {
    #path {
      display: block;
      margin-inline-start: 4px;
    }
    #path > svg {
      display: none;
    }
    h2 {
      padding-block: 20px 8px;
    }
    h2:first-of-type {
      padding-top: 0;
    }
    /* The pipe that joins all parts. */
    h2,
    ul {
      border-inline-start: 5px solid var(--pipe);
      padding-inline-start: 20px;
    }
    .dry {
      border-inline-start: 2px dashed var(--pipe);
      padding-inline-start: 23px;
    }
    .node::before {
      content: '';
      position: absolute;
      inset-inline-start: -21px;
      top: 50%;
      width: 20px;
      border-top: 5px solid var(--pipe);
    }
    .node.fault::before,
    .node.warn::before {
      inset-inline-start: -22px;
    }
    .node.held::before,
    .node.cut::before {
      border-top: 2px dashed var(--pipe);
    }
    .node.cut::after {
      content: '';
      position: absolute;
      inset-inline-start: -13px;
      top: calc(50% - 14px);
      height: 30px;
      width: 5px;
      background: var(--fault);
    }
  }
</style>
