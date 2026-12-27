<script lang="ts">
  import { untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import Path from '../components/Path.svelte';
  import { get, type ApiError } from '../lib/api';
  import { eventText } from '../lib/events';
  import { age, clock, formatNumber, moment, plain, shortAge } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import type { Finding } from '../lib/health';
  import { t } from '../lib/i18n';
  import { parts, stateOf } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import { session } from '../lib/session.svelte';
  import type { ConfigFile } from '../lib/types';

  /** Further findings that are listed. */
  const FINDINGS = 3;
  const EVENTS = 5;

  const number = (n: number) => formatNumber(n, prefs.lang);
  const stages = $derived.by(() => {
    const status = gateway.status;
    if (!status) return;
    const { connections } = parts(status, gateway.found, gateway.rates, gateway.old);
    const rate = status.connections.reduce((sum, c) => sum + (gateway.rates.perSecond(c.id) ?? 0), 0);
    return {
      ok: connections.filter((c) => c.state === 'ok').length,
      connections: connections.length,
      device: wrong.find((f) => f.kind.startsWith('connection_')),
      rate: Math.round(rate),
      waiting: status.sinks.reduce((sum, k) => sum + k.queue.depth, 0),
      outputs: status.sinks.length,
      output: wrong.find((f) => !f.kind.startsWith('connection_')),
    };
  });
  const up = $derived.by(() => {
    const status = gateway.status;
    const seconds = status ? age(status.started, status.now) : NaN;
    return Number.isNaN(seconds) ? '' : t('up_for', { time: shortAge(seconds, prefs.lang) });
  });
  const place = $derived(gateway.config?.node);

  const first = $derived(gateway.down ?? gateway.found[0]);
  const words = $derived(
    first ? gateway.say(first) : { title: t('nav_overview'), text: t('loading') },
  );
  const others = $derived(gateway.down ? [] : gateway.found.slice(1));
  const wrong = $derived(gateway.down ? [] : gateway.found.filter((f) => f.kind !== 'ok'));

  const isConnection = (f: Finding) => f.kind.startsWith('connection_');
  // An output that has a fault stops the values of all machines, so it is not left out for one of them.
  const listed = $derived.by(() => {
    const chosen = [...others.filter((f) => !isConnection(f)), ...others.filter(isConnection)];
    return others.filter((f) => chosen.indexOf(f) < FINDINGS);
  });
  const rest = $derived(others.filter((f) => !listed.includes(f)));
  const page = (f: Finding) => (isConnection(f) ? connectionHash(f.target!) : '#outputs');

  // A daemon that never answered can be one that has no config yet. Only an Engineer may look.
  const silent = $derived(!gateway.status && gateway.down?.code === 'daemon_unreachable');
  let empty = $state(false);
  /** Without TLS the file is never given. */
  let plainHttp = $state(false);
  $effect(() => {
    if (!silent || session.user?.role !== 'engineer') return;
    let over = false;
    let timer: ReturnType<typeof setTimeout>;
    const ask = () =>
      get<ConfigFile>('/api/config/file').then(
        (file) => (empty = file.reason === 'empty'),
        // Refused after a reload of the page without input, so it is asked again.
        (e: ApiError) => {
          if (e.code === 'tls_required') plainHttp = true;
          else if (!over) timer = setTimeout(ask, 30_000);
        },
      );
    untrack(ask);
    return () => {
      over = true;
      clearTimeout(timer);
    };
  });
</script>

{#snippet more(n: number, screen: 'outputs' | 'connections')}
  {#if n}
    <tr>
      <td colspan="3">
        <a class="l" href="#{screen}">{t('more_in', { n: number(n), place: t(`nav_${screen}`) })}</a>
      </td>
    </tr>
  {/if}
{/snippet}

{#snippet since(f: Finding)}
  <td class="n">{f.since && gateway.status ? clock(f.since, gateway.status.now, prefs.lang) : '–'}</td>
{/snippet}

<div class={{ old: gateway.stale && !gateway.down }}>
  <div class="top">
    <div>
      <h1>{t('nav_overview')}</h1>
      {#if place || up}
        <p class="soft">
          {#if place}<bdi>{plain(place.enterprise)}</bdi> / <bdi>{plain(place.site)}</bdi>.{/if}
          {up}
        </p>
      {/if}
    </div>
    {#if !gateway.down && first?.target}
      <div class="acts">
        <a class="b p" href={page(first)}
          >{isConnection(first) ? t('open_connection', { id: plain(first.target) }) : t('open_outputs')}</a
        >
      </div>
    {/if}
  </div>
  <div class="now">
    {#if first}
      <p class="headline">
        <Mark state={stateOf(first.kind)} /><span class={{ 'ok-dot': first.kind === 'ok' }}>{words.title}</span>
      </p>
    {/if}
    <p class="soft">{words.text}</p>
  </div>
  {#if silent && session.user?.role === 'viewer'}
    <p>{t('start_ask')}</p>
  {:else if silent && plainHttp}
    <p>{t('start_tls')}</p>
  {:else if silent && empty}
    <div class="acts"><a class="b p" href="#start">{t('start_title')}</a></div>
  {/if}
</div>

{#if gateway.status}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status.now, prefs.lang) })}</p>
    {/if}
    {#if stages}
      <ul class="flow">
        <li>
          <span class="soft">{t('stage_devices')}</span>
          <b>{t('stage_normal', { ok: number(stages.ok), n: number(stages.connections) })}</b>
          {#if stages.device}
            <span><Mark state={stateOf(stages.device.kind)} />{gateway.say(stages.device).title}</span>
          {:else}
            <span class="ok-dot">{t('stage_all_fine')}</span>
          {/if}
        </li>
        <li>
          <span class="soft">Heptgon</span>
          <b>{t('stage_rate', { n: number(stages.rate) })}</b>
          <span>{t('stage_buffer', { n: number(stages.waiting) })}</span>
        </li>
        <li>
          <span class="soft">{t('stage_broker')}</span>
          <b>{t('stage_outputs', { n: number(stages.outputs) })}</b>
          {#if stages.output}
            <span><Mark state={stateOf(stages.output.kind)} />{gateway.say(stages.output).title}</span>
          {:else if stages.outputs}
            <span class="ok-dot">{t('stage_connected')}</span>
          {/if}
        </li>
      </ul>
    {/if}
    <div class="two">
      <section>
        <h2>{t('attention')}</h2>
        {#if wrong.length}
          <table class="also">
            <thead><tr><th>{t('since')}</th><th>{t('source')}</th><th>{t('problem')}</th></tr></thead>
            <tbody>
              {#each [first!, ...listed] as finding (finding.kind + finding.target)}
                <tr>
                  {@render since(finding)}
                  <td><a class="l m" href={page(finding)}><bdi>{plain(finding.target ?? '')}</bdi></a></td>
                  <td><Mark state={stateOf(finding.kind)} />{gateway.say(finding).title}</td>
                </tr>
              {/each}
              {@render more(rest.filter((f) => !isConnection(f)).length, 'outputs')}
              {@render more(rest.filter(isConnection).length, 'connections')}
            </tbody>
          </table>
        {:else}
          <p class="soft">{t('nothing_wrong')}</p>
        {/if}
      </section>
      {#if gateway.log}
        {const log = $derived(gateway.log)}
        <section id="log">
          <h2>{t('recent')}</h2>
          <table>
            <thead><tr><th>{t('time')}</th><th>{t('event')}</th></tr></thead>
            <tbody>
              {#each log.events.slice(-EVENTS).toReversed() as event (event.id)}
                <tr>
                  <td class="n"><time datetime={event.ts}>{clock(event.ts, log.now, prefs.lang)}</time></td>
                  <td class="what">{eventText(event, prefs.lang)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
          <a class="l" href="#activity">{t('all_events')}</a>
        </section>
      {/if}
    </div>
    <details class="data">
      <summary>{t('data_path')}</summary>
      <Path status={gateway.status} />
    </details>
  </div>
{/if}

<style>
  .now {
    margin-bottom: 18px;
  }
  .headline {
    font-size: 17px;
    font-weight: 700;
  }
  .flow {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 40px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .flow li {
    position: relative;
    display: grid;
    align-content: start;
    gap: 2px;
    padding: 12px 16px;
    border: 1px solid var(--rule);
    border-radius: 8px;
    overflow-wrap: anywhere;
  }
  /* The pipe to the next stage. */
  .flow li + li::before {
    content: '';
    position: absolute;
    top: 50%;
    right: 100%;
    width: 40px;
    height: 3px;
    margin-right: 1px;
    background: var(--line2);
  }
  .flow b {
    font-size: 20px;
  }
  .two {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 24px;
    margin-block: 26px;
  }
  .two h2 {
    margin-bottom: 10px;
  }
  .what {
    overflow-wrap: anywhere;
  }
  td .l,
  #log > .l {
    display: inline-flex;
    align-items: center;
    min-height: 24px;
  }
  .data summary {
    min-height: 32px;
    font-weight: 700;
    cursor: pointer;
  }
  .data[open] summary {
    margin-bottom: 12px;
  }
  @media (min-width: 1200px) {
    .two {
      grid-template-columns: 3fr 2fr;
      align-items: start;
    }
  }
  @media (max-width: 760px) {
    .flow {
      grid-template-columns: minmax(0, 1fr);
      gap: 10px;
    }
    .flow li + li::before {
      display: none;
    }
  }
</style>
