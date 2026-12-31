<script lang="ts">
  import Inventory from '../components/Inventory.svelte';
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import { protocol, rateText, stateText } from '../lib/connections';
  import { age, formatNumber, moment, plain, shortAge } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { nothing } from '../lib/health';
  import { t } from '../lib/i18n';
  import { parts, type Source } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash, editHash } from '../lib/route';
  import { session } from '../lib/session.svelte';

  let problems = $state(false);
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
  const wanted = $derived(typed.trim().toLowerCase());
  const named = $derived(
    all.filter(({ connection, config }) =>
      `${connection.id}\n${config ? protocol(config.connector) : ''}\n${config?.asset ?? ''}`.toLowerCase().includes(wanted),
    ),
  );
  const shown = $derived(problems ? named.filter(hasProblem) : named);

  const wrong = $derived(all.filter(hasProblem).length);

  /** How long ago the device last answered. */
  function last({ connection, state }: Source): string {
    if (connection.down_since) {
      const seconds = age(connection.down_since, gateway.status!.now);
      return Number.isNaN(seconds) ? '–' : t('ago', { time: shortAge(seconds, prefs.lang) });
    }
    return state !== 'fault' && !gateway.old && gateway.rates.perSecond(connection.id) ? t('just_now') : '–';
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

<div class="top">
  <div>
    <h1>{t('nav_connections')}</h1>
    {#if all.length}
      <p class="soft">{t('connections_about', { n: number(all.length), bad: number(wrong) })}</p>
    {/if}
  </div>
  {#if session.user?.role === 'engineer'}
    <div class="acts"><a class="b p" href={editHash('connection')}>{t('edit_add_connection')}</a></div>
  {/if}
</div>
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
        <label class="field"
          ><span class="unseen">{t('find_in_connections')}</span><input
            type="search"
            placeholder={t('find_in_connections')}
            bind:value={typed}
          /></label
        >
        <label class="switch"
          ><input type="checkbox" role="switch" bind:checked={problems} />{t('only_problems')}</label
        >
      </div>
      {#if shown.length}
        <div class="scroll">
          <table class="stack">
            <thead>
              <tr>
                <th>{t('name')}</th>
                <th>{t('status')}</th>
                <th>{t('protocol')}</th>
                <th>{t('asset')}</th>
                <th class="num">{t('points')}</th>
                <th class="num">{t('values_per_second')}</th>
                <th>{t('last_seen')}</th>
              </tr>
            </thead>
            <tbody>
              {#each shown as source (source.connection.id)}
                {const { connection, state, config } = $derived(source)}
                <tr>
                  <td class="name">
                    <a class="l m" href={connectionHash(connection.id)}><bdi>{plain(connection.id)}</bdi></a>
                  </td>
                  <td class="state">
                    <span class={{ f: state === 'fault', w: state === 'warn', 'ok-dot': state === 'ok' }}
                      ><Mark {state} />{stateText(source, gateway.rates, prefs.lang)}</span
                    >
                  </td>
                  <td class="protocol">{config ? protocol(config.connector) : ''}</td>
                  <td class="m asset"><bdi>{plain(config?.asset ?? '')}</bdi></td>
                  <td class="num points n">
                    <span class="label">{t('points')}</span>
                    {number(connection.points)}
                    <div class="soft">{notGood(source)}</div>
                  </td>
                  <td class="num n rate">{rateText(connection.id, gateway.rates, prefs.lang) || '–'}</td>
                  <td class="n last">{last(source)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else}
        <p>{t(!named.length ? 'no_such_connection' : wanted ? 'no_problems_found' : 'no_problems')}</p>
      {/if}
    {/if}
  </div>
  {#if session.user?.role === 'engineer' && all.length}
    <Inventory ids={all.map(({ connection }) => connection.id)} />
  {/if}
{/if}

<style>
  .seen {
    margin-top: 18px;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 24px;
    margin-bottom: 12px;
  }
  .field {
    flex: 0 1 300px;
  }
  .switch {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 32px;
    cursor: pointer;
  }
  .switch input {
    width: 18px;
    min-height: 18px;
    margin: 0;
    accent-color: var(--act);
  }
  .label {
    display: none;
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
    .points {
      text-align: start;
    }
    .protocol {
      grid-area: 3/1;
    }
    .asset {
      grid-area: 3/2;
      text-align: end;
    }
    .label {
      display: inline;
    }
    .last {
      grid-column: 1/-1;
    }
  }
</style>
