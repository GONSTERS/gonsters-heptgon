<script lang="ts">
  import { untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import Path from '../components/Path.svelte';
  import { get, type ApiError } from '../lib/api';
  import { eventText } from '../lib/events';
  import { clock, formatNumber, moment, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import type { Finding } from '../lib/health';
  import { t } from '../lib/i18n';
  import { stateOf } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import { session } from '../lib/session.svelte';
  import type { ConfigFile } from '../lib/types';

  /** Further findings that are listed. */
  const FINDINGS = 3;
  const EVENTS = 5;

  const first = $derived(gateway.down ?? gateway.found[0]);
  const words = $derived(
    first ? gateway.say(first) : { title: t('nav_overview'), text: t('loading') },
  );
  const others = $derived(gateway.down ? [] : gateway.found.slice(1));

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
    <li>
      <a class="l" href="#{screen}"
        >{t('more_in', { n: formatNumber(n, prefs.lang), place: t(`nav_${screen}`) })}</a
      >
    </li>
  {/if}
{/snippet}

<div class={{ old: gateway.stale && !gateway.down }}>
  <div class="top">
    <div>
      <h1>
        {#if first}<Mark state={stateOf(first.kind)} big />{/if}{words.title}
      </h1>
      <p>{words.text}</p>
    </div>
    {#if !gateway.down && first?.target}
      <div class="acts">
        <a class="b p" href={page(first)}
          >{isConnection(first)
            ? t('open_connection', { id: plain(first.target) })
            : t('open_outputs')}</a
        >
      </div>
    {/if}
  </div>
  {#if silent && session.user?.role === 'viewer'}
    <p>{t('start_ask')}</p>
  {:else if silent && plainHttp}
    <p>{t('start_tls')}</p>
  {:else if silent && empty}
    <div class="acts"><a class="b p" href="#start">{t('start_title')}</a></div>
  {/if}
  {#if others.length}
    <ul class="also">
      {#each listed as finding (finding.kind + finding.target)}
        <li>
          <Mark state={stateOf(finding.kind)} /><a class="l" href={page(finding)}
            >{gateway.say(finding).title}</a
          >
        </li>
      {/each}
      {@render more(rest.filter((f) => !isConnection(f)).length, 'outputs')}
      {@render more(rest.filter(isConnection).length, 'connections')}
    </ul>
  {/if}
</div>

{#if gateway.status}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status.now, prefs.lang) })}</p>
    {/if}
    <Path status={gateway.status} />
    {#if gateway.log}
      {const log = $derived(gateway.log)}
      <section id="log">
        <h2>{t('recent')}</h2>
        <ol>
          {#each log.events.slice(-EVENTS).toReversed() as event (event.id)}
            <li>
              <time datetime={event.ts}>{clock(event.ts, log.now, prefs.lang)}</time>
              <span>{eventText(event, prefs.lang)}</span>
            </li>
          {/each}
        </ol>
        <a class="l" href="#activity">{t('all_events')}</a>
      </section>
    {/if}
  </div>
{/if}

<style>
  .also {
    display: grid;
    column-gap: 32px;
    margin: -16px 0 28px;
    padding: 0;
    list-style: none;
  }
  @media (min-width: 961px) {
    .also {
      grid-template-columns: 1fr 1fr;
    }
  }
  .also li {
    display: flex;
    align-items: center;
  }
  .l {
    display: inline-flex;
    align-items: center;
    min-height: 44px;
  }
  #log {
    margin-top: 44px;
    border-top: 1px solid var(--rule);
    padding-top: 18px;
  }
  ol {
    display: grid;
    grid-template-columns: minmax(76px, max-content) 1fr;
    column-gap: 12px;
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
  }
  ol li {
    display: grid;
    grid-column: 1 / -1;
    grid-template-columns: subgrid;
    padding: 5px 0;
  }
  ol span {
    overflow-wrap: anywhere;
  }
</style>
