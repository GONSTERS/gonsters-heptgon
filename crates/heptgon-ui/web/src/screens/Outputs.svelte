<script lang="ts">
  import Catalogue from '../components/Catalogue.svelte';
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import { age, amount, clock, formatNumber, moment, plain, span } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { nothing } from '../lib/health';
  import { t, tables, type Key } from '../lib/i18n';
  import { parts, type Output } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';
  import { editHash } from '../lib/route';
  import { session } from '../lib/session.svelte';
  import { losses } from '../lib/rates';
  import type { SinkReport, Status } from '../lib/types';

  const KINDS: Record<string, string> = {
    'mqtt-json': 'JSON',
    'mqtt-sparkplug': 'Sparkplug B',
    'http-push': 'JSON, HTTPS push',
    influxdb: 'InfluxDB',
    postgresql: 'PostgreSQL',
    mssql: 'SQL Server',
    file: 'CSV / Parquet',
    amqp: 'AMQP (RabbitMQ)',
    'opcua-server': 'OPC UA server',
    kafka: 'Kafka',
  };

  const drawn = $derived(
    gateway.status ? parts(gateway.status, gateway.found, gateway.rates, gateway.old).outputs : [],
  );
  // Fixed for this screen: another user gets a new one.
  const engineer = session.user?.role === 'engineer';
  const number = (n: number) => formatNumber(n, prefs.lang);

  function state({ sink, finding }: Output, now: string): string {
    if (sink.connected) return t(finding ? 'connected_not_sent' : 'connected');
    const seconds = age(finding?.since ?? '', now);
    if (Number.isNaN(seconds)) return t('not_connected');
    return t('no_connection_for', { time: span(seconds, prefs.lang) });
  }

  function oldest({ queue }: SinkReport): string {
    const time = span(queue.oldest_age_ms! / 1000, prefs.lang);
    const max = queue.max_age_s && span(queue.max_age_s, prefs.lang);
    return max ? t('old_of', { time, max }) : t('old_only', { time });
  }

  const lost = (sink: SinkReport) => Object.entries(losses(sink)).filter(([, n]) => n > 0);

  function lostLabel(reason: string): string {
    const key = `lost_${reason}`;
    return Object.hasOwn(tables.en, key) ? t(key as Key) : plain(reason);
  }

  const configured = (sink: SinkReport) => gateway.config?.sinks.find((s) => s.id === sink.id);
  // The status only tells the two MQTT kinds apart; the type is in the running config.
  const typeOf = (sink: SinkReport) => configured(sink)?.type ?? sink.kind;

  function host(sink: SinkReport): Key | undefined {
    const { connected, sparkplug } = sink;
    if (sparkplug!.host_online !== null) {
      return sparkplug!.host_online ? 'host_is_online' : 'host_is_offline';
    }
    if (sparkplug!.awaiting_host) return 'host_is_silent';
    if (connected) return 'host_is_unset';
    // Without the broker only the config tells whether there is one.
    const known = configured(sink);
    return known && (known.sparkplug?.primary_host_id ? 'host_is_unknown' : 'host_is_unset');
  }
</script>

{#snippet row(label: string, value: string, key?: string)}
  <div>
    <dt>{label} {#if key}<code>{key}</code>{/if}</dt>
    <dd><bdi>{value}</bdi></dd>
  </div>
{/snippet}

{#snippet facts(output: Output, status: Status)}
  {const { sink, tank } = $derived(output)}
  {const url = $derived(configured(sink)?.url)}
  {const mqtt = $derived(typeOf(sink).startsWith('mqtt-'))}
  {const primary = $derived(sink.sparkplug && host(sink))}
  {const { queue, sparkplug } = $derived(sink)}
  <div>
    <h3>{t('connection')}</h3>
    <dl>
      <div>
        <dt>{t('status')}</dt>
        <dd class={{ f: output.state === 'fault', w: output.state === 'warn' }}>
          <Mark state={output.state} />{state(output, status.now)}
        </dd>
      </div>
      {#if url}{@render row(t(mqtt ? 'broker' : 'destination'), plain(url))}{/if}
      {#if sink.last_error}{@render row(t('last_error'), plain(sink.last_error))}{/if}
      {@render row(t('connects'), number(sink.connects))}
      {@render row(t(mqtt ? 'acked' : 'acked_other'), number(sink.acked))}
    </dl>
  </div>
  <div>
    <h3>{t('waiting_values')}</h3>
    <dl>
      {@render row(t('number'), number(queue.depth))}
      {@render row(t('space'), amount(queue.bytes, queue.max_bytes, prefs.lang), 'max_bytes')}
      {#if tank.waiting && queue.oldest_age_ms !== null}
        {@render row(t('oldest_value'), oldest(sink), 'max_age_s')}
      {/if}
      {@render row(t('replaying'), t(queue.replaying ? 'yes' : 'no'))}
    </dl>
  </div>
  <div>
    <h3>{t('lost_values')}</h3>
    <dl>
      {#each lost(sink) as [reason, n] (reason)}
        {@render row(!mqtt && reason === 'rejected' ? t('lost_rejected_other') : lostLabel(reason), number(n))}
      {:else}{@render row(t('number'), number(0))}{/each}
    </dl>
  </div>
  {#if sparkplug}
    <div>
      <h3>Sparkplug B</h3>
      <dl>
        {@render row(t('births'), number(sparkplug.births))}
        {@render row(t('rebirths'), number(sparkplug.rebirths_accepted))}
        {@render row(
          t('rebirths_refused'),
          sparkplug.rebirths_rate_limited + sparkplug.rebirths_not_ready === 0
            ? number(0)
            : t('rebirths_why', {
                soon: number(sparkplug.rebirths_rate_limited),
                early: number(sparkplug.rebirths_not_ready),
              }),
        )}
        {#if primary}{@render row(t('host'), t(primary), 'primary_host_id')}{/if}
      </dl>
    </div>
  {/if}
{/snippet}

<h1>{t('nav_outputs')}</h1>
{#if engineer}
  <p class="add"><a class="b" href={editHash('sink')}>{t('edit_add_sink')}</a></p>
{/if}
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if !gateway.status}
  {#if !gateway.down}<p>{t('loading')}</p>{/if}
{:else}
  {const status = $derived(gateway.status)}
  <div class={{ old: gateway.old }}>
    {#if gateway.old}
      <p class="seen">{t('seen', { time: moment(status.now, prefs.lang) })}</p>
    {/if}
    {#each drawn as output (output.sink.id)}
      <section>
        <div>
          <h2>{plain(output.sink.id)}</h2>
          <p class="soft">{KINDS[typeOf(output.sink)] ?? plain(typeOf(output.sink))}</p>
          {#if engineer}
            <p>
              <a class="l" href={editHash('sink', output.sink.id)}
                >{t('edit_link', { id: plain(output.sink.id) })}</a
              >
            </p>
          {/if}
        </div>
        <div class="all">
          {#if !gateway.down}
            {#each gateway.found.filter((f) => f.target === output.sink.id && !f.kind.startsWith('connection_')) as finding (finding.kind)}
              <Notice {finding} />
            {/each}
          {/if}
          <div class="groups">{@render facts(output, status)}</div>
        </div>
      </section>
    {:else}
      {const { title, text } = $derived(nothing('sinks', gateway.config, prefs.lang))}
      <p>{title}. {text}</p>
    {/each}
    {#if drawn.length}
      <p class="since soft">
        {t('counters', { time: clock(status.started, status.now, prefs.lang) })}
      </p>
    {/if}
  </div>
{/if}

{#if gateway.status}<Catalogue />{/if}

<style>
  .add {
    margin-bottom: 18px;
  }
  h1 {
    margin-bottom: 18px;
  }
  .seen {
    margin-top: 18px;
  }
  section {
    display: grid;
    grid-template-columns: 220px minmax(0, 1fr);
    gap: 12px 32px;
    border-top: 1px solid var(--rule);
    padding-top: 20px;
    margin-bottom: 28px;
  }
  .all {
    display: grid;
    gap: 20px;
  }
  .groups {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 330px), 1fr));
    gap: 24px 40px;
  }
  h3 {
    font-size: 16px;
    font-weight: 600;
    margin-bottom: 4px;
  }
  dt {
    color: var(--soft);
  }
  dl {
    margin: 0;
  }
  dl div {
    display: grid;
    grid-template-columns: min(11rem, 40%) minmax(0, 1fr);
    gap: 0 16px;
    padding: 4px 0;
  }
  dd {
    margin: 0;
    font-variant-numeric: tabular-nums lining-nums;
    overflow-wrap: anywhere;
  }
  .since {
    max-width: 66ch;
  }
  @media (max-width: 900px) {
    section {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
