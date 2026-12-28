<script lang="ts">
  import { get } from '../lib/api';
  import { moment, plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import type { Fleet } from '../lib/types';
  import Mark from '../components/Mark.svelte';

  const MARKS = { online: 'ok', offline: 'fault', stale: 'warn', unknown: 'warn' } as const;

  let fleet = $state.raw<Fleet>();
  let failed = $state(false);

  $effect(() => {
    const load = () =>
      get<Fleet>('/api/fleet').then(
        (answer) => {
          fleet = answer;
          failed = false;
        },
        () => (failed = true),
      );
    load();
    const timer = setInterval(load, 5000);
    return () => clearInterval(timer);
  });

  type Gateway = Fleet['gateways'][number];
  const off = (g: Gateway) => g.connections.filter((c) => c.state !== 'online');
</script>

<h1>{t('nav_fleet')}</h1>
{#if failed}<p class="f" role="alert"><Mark state="fault" />{t('yaml_not_known')}</p>{/if}
{#if fleet && !fleet.enabled}
  <p>{t('fleet_off')}</p>
  <pre class="m">fleet:
  url: mqtts://broker:8883</pre>
{:else if fleet}
  {#if !fleet.connected}<p class="w" role="status"><Mark state="warn" />{t('fleet_no_broker')}</p>{/if}
  {#if !fleet.gateways.length}
    <p>{t('fleet_none')}</p>
  {:else}
    <table>
      <thead>
        <tr>
          <th scope="col">{t('fleet_gateway')}</th>
          <th scope="col">{t('fleet_site')}</th>
          <th scope="col">{t('fleet_state')}</th>
          <th scope="col">{t('fleet_connections')}</th>
          <th scope="col">{t('fleet_version')}</th>
          <th scope="col">{t('fleet_last')}</th>
        </tr>
      </thead>
      <tbody>
        {#each fleet.gateways as g (`${g.root}/${g.node}`)}
          <tr>
            <th scope="row">
              <bdi class="m">{plain(g.node)}</bdi>
              {#if g.standby_of}
                <div>{t('fleet_standby_of', { node: plain(g.standby_of) })}</div>
              {/if}
              {#if g.config_differs.length}
                <div class="w">
                  <Mark state="warn" />{t('fleet_differs', { sections: g.config_differs.join(', ') })}
                </div>
              {/if}
            </th>
            <td class="m"><bdi>{plain(g.root)}</bdi></td>
            <td><Mark state={MARKS[g.state]} />{t(`fleet_${g.state}`)}</td>
            <td>
              {#if g.connections.length && !off(g).length}
                {t('fleet_all_online', { count: String(g.connections.length) })}
              {:else}
                {#each off(g) as c (c.id)}
                  <div><bdi class="m">{plain(c.id)}</bdi>: <bdi>{plain(c.error_code ?? c.state)}</bdi></div>
                {/each}
              {/if}
            </td>
            <td class="m"><bdi>{plain(g.version ?? '')}</bdi></td>
            <td>{g.ts && !Number.isNaN(Date.parse(g.ts)) ? moment(g.ts, prefs.lang) : ''}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
{/if}
