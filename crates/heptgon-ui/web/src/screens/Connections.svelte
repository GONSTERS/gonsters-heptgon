<script lang="ts">
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import { protocol, rateText, stateText } from '../lib/connections';
  import { formatNumber, moment, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { nothing } from '../lib/health';
  import { t } from '../lib/i18n';
  import { parts, type Source } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash, editHash } from '../lib/route';
  import { session } from '../lib/session.svelte';

  /** From more connections on, the names can be searched. */
  const FEW = 20;

  let problems = $state(false);
  /** The connection whose details stand beside the list. */
  let selected = $state('');
  let typed = $state('');

  const number = (n: number) => formatNumber(n, prefs.lang);
  const hasProblem = ({ state, connection }: Source) =>
    state !== 'ok' || !!connection.points_now?.uncertain;

  // The status has them by name.
  const all = $derived.by(() => {
    if (!gateway.status) return [];
    const { connections } = parts(gateway.status, gateway.found, gateway.rates, gateway.old);
    const known = new Map(gateway.config?.connections.map((c, i) => [c.id, { ...c, i }]));
    return connections
      .map((source) => ({ ...source, config: known.get(source.connection.id) }))
      .sort((a, b) => (a.config?.i ?? known.size) - (b.config?.i ?? known.size));
  });
  const searched = $derived(all.length > FEW);
  const wanted = $derived(searched ? typed.trim().toLowerCase() : '');
  const named = $derived(all.filter((s) => s.connection.id.toLowerCase().includes(wanted)));
  const shown = $derived(problems ? named.filter(hasProblem) : named);

  const chosen = $derived(shown.find((s) => s.connection.id === selected));
  const engineer = $derived(session.user?.role === 'engineer');

  /** A click on a row, but not on what has its own use there. */
  function pick(event: MouseEvent, id: string) {
    if (!(event.target as Element).closest('a, button')) selected = id;
  }

  function notGood({ connection: { points_now: now } }: Source): string {
    if (!now) return '';
    const said = [
      now.bad && t('n_not_valid', { n: number(now.bad) }),
      now.uncertain && t('n_uncertain', { n: number(now.uncertain) }),
      now.unread && t('n_unread', { n: number(now.unread) }),
    ];
    return said.filter(Boolean).join(', ');
  }
</script>

<h1>{t('nav_connections')}</h1>
{#if session.user?.role === 'engineer'}
  <p class="add"><a class="b" href={editHash('connection')}>{t('edit_add_connection')}</a></p>
{/if}
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if !gateway.status}
  {#if !gateway.down}<p>{t('loading')}</p>{/if}
{:else}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(gateway.status.now, prefs.lang) })}</p>
    {/if}
    {#if !all.length}
      {const { title, text } = $derived(nothing('connections', gateway.config, prefs.lang))}
      <p>{title}. {text}</p>
    {:else}
      <div class="bar">
        {#if searched}
          <label class="field">{t('find_connection')}<input type="search" bind:value={typed} /></label>
        {/if}
        <label class="switch"
          ><input type="checkbox" role="switch" bind:checked={problems} />{t('only_problems')}</label
        >
      </div>
      {#if shown.length}
        <div class={['split', chosen && 'open']}>
        <div class="scroll">
          <table class="stack">
            <thead>
              <tr>
                <th>{t('name')}</th>
                <th>{t('status')}</th>
                <th class="protocol">{t('protocol')}</th>
                <th class="asset">{t('asset')}</th>
                <th>{t('points')}</th>
                <th class="num">{t('values_per_second')}</th>
              </tr>
            </thead>
            <tbody>
              {#each shown as source (source.connection.id)}
                {const { connection, state, config } = $derived(source)}
                <!-- The button in the row does the same from the keyboard. -->
                <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
                <tr aria-selected={chosen ? selected === connection.id : undefined} onclick={(e) => pick(e, connection.id)}>
                  <td class="name">
                    <a class="l m" href={connectionHash(connection.id)}><bdi>{plain(connection.id)}</bdi></a>
                    <button
                      class="more"
                      type="button"
                      aria-pressed={selected === connection.id}
                      aria-label={t('details_of', { name: plain(connection.id) })}
                      onclick={() => (selected = selected === connection.id ? '' : connection.id)}
                    ></button>
                  </td>
                  <td class="state">
                    <span class={{ f: state === 'fault', w: state === 'warn' }}
                      ><Mark {state} />{stateText(source, gateway.rates, prefs.lang)}</span
                    >
                  </td>
                  <td class="protocol">{config ? protocol(config.connector) : ''}</td>
                  <td class="m asset"><bdi>{plain(config?.asset ?? '')}</bdi></td>
                  <td class="points n">
                    <span class="label">{t('points')}</span>
                    {number(connection.points)}
                    <div class="soft">{notGood(source)}</div>
                  </td>
                  <td class="num n rate">{rateText(connection.id, gateway.rates, prefs.lang) || '–'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        {#if chosen}
          {const { connection, state, config } = $derived(chosen)}
          <section class="panel-side" aria-labelledby="chosen">
            <h2 id="chosen" class="m"><bdi>{plain(connection.id)}</bdi></h2>
            <p class={{ f: state === 'fault', w: state === 'warn' }}>
              <Mark {state} />{stateText(chosen, gateway.rates, prefs.lang)}
            </p>
            <dl>
              <dt>{t('protocol')}</dt>
              <dd>{config ? protocol(config.connector) : ''}</dd>
              <dt>{t('asset')}</dt>
              <dd class="m"><bdi>{plain(config?.asset ?? '')}</bdi></dd>
              <dt>{t('points')}</dt>
              <dd class="n">{number(connection.points)} <span class="soft">{notGood(chosen)}</span></dd>
              <dt>{t('values_per_second')}</dt>
              <dd class="n">{rateText(connection.id, gateway.rates, prefs.lang) || '–'}</dd>
            </dl>
            <div class="acts">
              <a class="b p" href={connectionHash(connection.id)}>{t('open_connection', { id: plain(connection.id) })}</a>
              {#if engineer}<a class="b" href={editHash('connection', connection.id)}>{t('edit_connection', { id: plain(connection.id) })}</a>{/if}
              <button class="l" type="button" onclick={() => (selected = '')}>{t('close')}</button>
            </div>
          </section>
        {/if}
        </div>
      {:else}
        <p>{t(!named.length ? 'no_such_connection' : wanted ? 'no_problems_found' : 'no_problems')}</p>
      {/if}
    {/if}
  </div>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .add {
    margin-bottom: 18px;
  }
  .seen {
    margin-top: 18px;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 8px 32px;
    margin-bottom: 12px;
  }
  .field {
    flex: 0 1 340px;
  }
  .switch {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 44px;
    cursor: pointer;
  }
  .switch input {
    width: 20px;
    min-height: 20px;
    margin: 0;
    accent-color: var(--act);
  }
  .name {
    min-width: 11rem;
  }
  /* A chevron without text, so the cell stays the name of the connection. */
  .more {
    width: 28px;
    height: 28px;
    margin-inline-start: 6px;
    border: 0;
    background: none;
    color: var(--act);
    vertical-align: middle;
    cursor: pointer;
  }
  .more::before {
    content: '';
    display: inline-block;
    width: 7px;
    height: 7px;
    border-top: 2px solid;
    border-right: 2px solid;
    rotate: 45deg;
  }
  .state,
  .points {
    min-width: 7.5rem;
  }
  .asset {
    min-width: 10rem;
  }
  .label {
    display: none;
  }
  /* Beside the details there is no room for what they say too. */
  @media (min-width: 1100px) {
    .split.open th.protocol,
    .split.open td.protocol,
    .split.open th.asset,
    .split.open td.asset {
      display: none;
    }
  }
  @media (max-width: 760px) {
    tr {
      grid-template-columns: 1fr auto;
      column-gap: 12px;
    }
    .rate {
      grid-area: 1/2;
    }
    .state,
    .points {
      grid-column: 1/-1;
    }
    .protocol {
      grid-area: 3/1;
    }
    .asset {
      grid-area: 3/2;
      text-align: end;
    }
    .name,
    .asset {
      min-width: 0;
    }
    .label {
      display: inline;
    }
  }
</style>
