<script lang="ts">
  import Mark from '../components/Mark.svelte';
  import Path from '../components/Path.svelte';
  import { get } from '../lib/api';
  import { eventText } from '../lib/events';
  import { clock, formatNumber, moment, plain } from '../lib/format';
  import { gateway, watchConfig } from '../lib/gateway.svelte';
  import type { Finding } from '../lib/health';
  import { t } from '../lib/i18n';
  import { stateOf } from '../lib/parts';
  import { poll } from '../lib/poll';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import type { EventPage } from '../lib/types';

  /** Further findings that are listed, and events. */
  const MOST = 5;

  const first = $derived(gateway.down ?? gateway.found[0]);
  const words = $derived(
    first ? gateway.say(first) : { title: t('nav_overview'), text: t('loading') },
  );
  const others = $derived(gateway.down ? [] : gateway.found.slice(1));

  const isConnection = (f: Finding) => f.kind.startsWith('connection_');
  const page = (f: Finding) => (isConnection(f) ? connectionHash(f.target!) : '#outputs');

  let log = $state.raw<EventPage>();

  async function readEvents(): Promise<void> {
    const last = log?.events.at(-1)?.id ?? 0;
    const page = await get<EventPage>(`/api/events?after=${last}`);
    // After a restart the numbers start again.
    if (log && page.epoch !== log.epoch) {
      log = undefined;
      return readEvents();
    }
    log = { ...page, events: [...(log?.events ?? []), ...page.events].slice(-MOST) };
  }

  $effect(() => poll(readEvents, 5000).stop);
  $effect(watchConfig);
</script>

<div class="top">
  <div>
    <h1>
      {#if first}<Mark state={stateOf(first.kind)} big />{/if}{words.title}
    </h1>
    <p>{words.text}</p>
    {#if others.length}
      <ul class="also">
        {#each others.slice(0, MOST) as finding (finding.kind + finding.target)}
          <li>
            <Mark state={stateOf(finding.kind)} /><a class="l" href={page(finding)}
              >{gateway.say(finding).title}</a
            >
          </li>
        {/each}
        {#if others.length > MOST}
          <li>
            <a class="l" href="#connections"
              >{t('more', { n: formatNumber(others.length - MOST, prefs.lang) })}</a
            >
          </li>
        {/if}
      </ul>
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

{#if gateway.status}
  <div class={{ old: gateway.down }}>
    {#if gateway.down}
      <p class="seen">{t('seen', { time: moment(gateway.status.now, prefs.lang) })}</p>
    {/if}
    <Path status={gateway.status} />
    {#if log}
      <section id="log">
        <h2>{t('recent')}</h2>
        <ol>
          {#each log.events.toReversed() as event (event.id)}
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
    margin: 10px 0 0;
    padding: 0;
    list-style: none;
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
