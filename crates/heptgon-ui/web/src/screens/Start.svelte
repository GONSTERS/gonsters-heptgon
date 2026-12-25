<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import Points from '../components/Points.svelte';
  import SchemaFields from '../components/SchemaFields.svelte';
  import { ApiError, get, post } from '../lib/api';
  import { formMessage, loadMessage, openForm, REASONS } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
  import { keep } from '../lib/keep';
  import { connectionHash } from '../lib/route';
  import { connectionFields, fields, type Field, type Schema } from '../lib/schema';
  import { ending, session } from '../lib/session.svelte';
  import type { ConfigFile, Diagnostic } from '../lib/types';

  type Values = Record<string, unknown>;
  type Part = 'node' | 'sink' | 'connection';
  type Form = Record<Part, Values>;
  /** What was entered for a connector that is not chosen now. */
  type Other = { block?: unknown; points?: unknown; pasted: string };

  /** It needs a secret, and none can be saved before the gateway runs. */
  const NO_SECRET = 'snmp';

  /** How long the start may take before the page says how to look. */
  const LATE = 30_000;
  /** Where a diagnostic of the gateway has its field. */
  const PLACES: [Part, RegExp][] = [
    ['node', /^node\.(id|enterprise|site|hierarchy)(?:\[\d+\])?$/],
    ['sink', /^sinks\[0\]\.(url|mqtt_version)$/],
    ['connection', /^connections\[0\]\.(id|asset|connector)$/],
  ];
  /** As in examples/sim-demo.yaml. */
  const START: Form = {
    node: { hierarchy: ['line', 'asset'] },
    sink: {
      id: 'json-uns',
      type: 'mqtt-json',
      mqtt_version: '3.1.1',
      qos: 1,
      queue: {
        overflow: 'drop_oldest',
        max_bytes: '256MiB',
        max_age_s: 86400,
        fsync: 'interval',
        fsync_interval_ms: 1000,
        inflight: 32,
        replay_max_msgs_per_s: 10000,
      },
    },
    connection: {
      id: 'sim01',
      connector: 'sim',
      asset: 'line1/demo',
      interval_ms: 1000,
      timeout_ms: 5000,
      max_inflight: 1,
      max_batch: 100,
      points: [
        {
          path: 'spindle/speed',
          address: 'sine:amplitude=1500,offset=1500,period_s=20',
          type: 'float64',
          unit: 'rpm',
          deadband: { abs: 5 },
          heartbeat_s: 60,
        },
        { path: 'counter/parts', address: 'counter:step=1', type: 'int32' },
        { path: 'door/open', address: 'toggle:period_s=15', type: 'bool', interval_ms: 500 },
      ],
    },
  };

  const engineer = session.user?.role === 'engineer';

  let schema = $state.raw<Schema>();
  let value = $state.raw<Form>(START);
  let others: Record<string, Other> = {};
  /** Why there is no form. */
  let stop = $state.raw<{ message: () => string; retry?: boolean; done?: boolean }>();
  let said = $state.raw<{ text: () => string; diagnostics: Diagnostic[] }>();
  let alert = $state<HTMLElement>();
  let message = $state<HTMLElement>();
  let status = $state<HTMLElement>();
  let saving = $state(false);
  /** The id of the connection that was written. */
  let written = $state<string>();
  let late = $state(false);
  let pasted = $state('');
  /** Typed, and not yet in `value`: that happens when the control is left. */
  let typing = false;
  let left = false;
  let timer: ReturnType<typeof setTimeout>;

  // The simulator's entry is compared with `value` once it is chosen again.
  const elsewhere = () =>
    Object.entries(others).some(([k, o]) => k !== 'sim' && (o.block || o.points || o.pasted.trim()));
  const changed = () =>
    written === undefined &&
    !stop &&
    !!schema &&
    (typing || !!pasted.trim() || keep(START, value) !== START || elsewhere());
  openForm.changed = changed;
  const me = session.user?.user ?? '';
  // The server ended the session: the input waits for the same user, in memory only.
  function hold() {
    if (!changed()) return;
    if (typing) document.activeElement?.dispatchEvent(new Event('change', { bubbles: true }));
    ending.held = { user: me, form: 'start', start: START, value, pasted, others };
  }
  if (ending.held?.user !== me) delete ending.held;
  ending.run = hold;
  onDestroy(() => {
    left = true;
    clearTimeout(timer);
    if (ending.run === hold) ending.run = () => {};
    if (openForm.changed === changed) openForm.changed = () => false;
  });

  async function load() {
    stop = undefined;
    try {
      const [read, file] = await Promise.all([
        get<Schema>('/api/config/schema'),
        get<ConfigFile>('/api/config/file'),
      ]);
      const { reason } = file;
      if (reason !== 'empty') {
        stop = reason
          ? { message: () => t(REASONS[reason]) }
          : { message: () => t('start_done'), done: true };
        return;
      }
      schema = read;
      const kept = ending.held;
      delete ending.held;
      if (kept?.form === 'start') {
        value = kept.value as Form;
        pasted = kept.pasted;
        others = (kept.others ?? {}) as Record<string, Other>;
      }
    } catch (e) {
      stop = { message: () => loadMessage(e as ApiError), retry: true };
    }
  }

  $effect(() => {
    if (engineer) untrack(load);
  });

  // The frame asks for the status. Once it has one, the gateway runs.
  $effect(() => {
    if (written !== undefined && gateway.status && !gateway.down) location.hash = connectionHash(written);
  });

  const of = (def: string, keys: string[]): Field[] => {
    const all = fields(schema!, def);
    return keys.map((key) => all.find((f) => f.key === key)!);
  };
  const connector = $derived(String(value.connection.connector ?? ''));

  /** The choice of the connector and its block, without what only a running gateway can keep. */
  const link = $derived(
    schema &&
      connectionFields(schema, connector)
        .filter((f) => ['id', 'connector', 'asset', connector].includes(f.key))
        .map((f): Field => {
          if (f.key === 'connector') return { ...f, choices: f.choices!.filter((c) => c !== NO_SECRET) };
          return f.fields ? { ...f, fields: f.fields.filter((sub) => !sub.secret) } : f;
        }),
  );

  const parts = $derived(
    schema && {
      node: of('RawNode', ['id', 'enterprise', 'site', 'hierarchy']),
      sink: of('RawSink', ['url', 'mqtt_version']).map((f): Field =>
        f.key === 'mqtt_version' ? { ...f, kind: 'choice', choices: ['3.1.1', '5'] } : f,
      ),
    },
  );

  const placed = $derived.by(() => {
    const errors: Record<Part, Record<string, string>> = { node: {}, sink: {}, connection: {} };
    const rest: Diagnostic[] = [];
    for (const d of said?.diagnostics ?? []) {
      const found = PLACES.map(([part, at]) => [part, at.exec(d.path)?.[1]] as const).find(([, key]) => key);
      if (!found) rest.push(d);
      else {
        const [part, key] = found;
        errors[part][key!] = [errors[part][key!], plain(d.message)].filter(Boolean).join(' ');
      }
    }
    return { errors, rest };
  });

  function edit(part: Part, next: Values) {
    said = undefined;
    typing = false;
    value = { ...value, [part]: part === 'connection' ? swap(next) : next };
  }

  /** The block and the points are of one connector: its addresses are not valid for another. */
  function swap(next: Values): Values {
    const now = String(next.connector ?? '');
    if (now === connector) return next;
    const { [connector]: block, points, ...rest } = next;
    others[connector] = { block, points, pasted };
    const back = others[now];
    pasted = back?.pasted ?? '';
    if (back?.block !== undefined) rest[now] = back.block;
    if (back?.points !== undefined) rest.points = back.points;
    return rest;
  }

  function setPoints(points: unknown[] | undefined) {
    const next: Values = { ...value.connection, points };
    if (!points) delete next.points;
    edit('connection', next);
  }

  async function fault(text: () => string, diagnostics: Diagnostic[] = []) {
    said = { text, diagnostics };
    await tick();
    alert?.focus();
  }

  async function send(event: Event) {
    event.preventDefault();
    if (saving) return;
    if (pasted.trim()) return void fault(() => t('edit_pasted'));
    said = undefined;
    saving = true;
    const { node, sink, connection } = value;
    // An emptied field is sent empty, so that the gateway names it and not only the request.
    const body = {
      node: { id: '', enterprise: '', site: '', hierarchy: [], ...node },
      sink: { url: '', ...sink },
      connection: { id: '', connector: '', asset: '', ...connection },
    };
    try {
      await post('/api/first-run', body);
      if (left) return;
      written = String(body.connection.id);
      timer = setTimeout(() => (late = true), LATE);
      await tick();
      status?.focus();
    } catch (e) {
      if (left) return;
      const { code, body } = e as ApiError;
      if (code === 'not_empty') {
        stop = { message: () => t('start_done'), done: true };
        await tick();
        message?.focus();
        return;
      }
      const diagnostics = (body as { diagnostics?: Diagnostic[] } | undefined)?.diagnostics;
      // The button is on again before the focus moves.
      saving = false;
      fault(
        () =>
          code === 'invalid'
            ? t('start_invalid')
            : code === 'new_secret_reference'
              ? t('start_err_secret')
              : formMessage(code),
        diagnostics,
      );
    } finally {
      saving = false;
    }
  }
</script>

<h1>{t('start_title')}</h1>

{#if !engineer}
  <p>{t('start_viewer')}</p>
{:else if stop}
  <p role="alert" tabindex="-1" bind:this={message}>{#if !stop.done}<Mark state="fault" />{/if}{stop.message()}</p>
  <div class="acts">
    {#if stop.retry}<button class="b" type="button" onclick={load}>{t('edit_retry')}</button>{/if}
    <a class="b" href="#overview">{t('start_overview')}</a>
  </div>
{:else if written !== undefined}
  <p tabindex="-1" bind:this={status}>{t('start_waiting')}</p>
  <div role="status">
    {#if late}
      <p class="w"><Mark state="warn" />{t('start_late')}</p>
      <pre class="m">sudo systemctl status heptgond
journalctl -u heptgond</pre>
    {/if}
  </div>
{:else if !parts}
  <p>{t('start_loading')}</p>
{:else}
  <p class="soft intro">{t('start_intro')}</p>
  <form onsubmit={send} oninput={() => (typing = true)} onchange={() => (typing = false)} novalidate>
    <section aria-labelledby="start-node">
      <h2 id="start-node">{t('start_node')}</h2>
      <SchemaFields fields={parts.node} value={value.node} errors={placed.errors.node} onchange={(v) => edit('node', v)} />
    </section>
    <section aria-labelledby="start-broker">
      <h2 id="start-broker">{t('start_broker')}</h2>
      <SchemaFields fields={parts.sink} value={value.sink} errors={placed.errors.sink} onchange={(v) => edit('sink', v)} />
    </section>
    <section aria-labelledby="start-connection">
      <h2 id="start-connection">{t('start_connection')}</h2>
      <p class="soft">{t(connector === 'sim' ? 'start_sim' : 'start_device')}</p>
      <SchemaFields
        fields={link!}
        value={value.connection}
        errors={placed.errors.connection}
        onchange={(v) => edit('connection', v)}
      />
      <h3 id="points">{t('edit_points')}</h3>
      {#key connector}
        <Points
          fields={fields(schema!, 'RawPoint')}
          points={value.connection.points}
          onchange={setPoints}
          bind:text={pasted}
        />
      {/key}
    </section>

    {#if said}
      <p class="f" role="alert" tabindex="-1" bind:this={alert}><Mark state="fault" />{said.text()}</p>
      {#if placed.rest.length}
        <ul>
          {#each placed.rest as d, i (i)}
            <li>{plain(d.path ? `${d.path}: ${d.message}` : d.message)}</li>
          {/each}
        </ul>
      {/if}
    {/if}
    <p role="status">{saving ? t('start_saving') : ''}</p>

    <div class="acts">
      <button class="b p" type="submit" disabled={saving}>{t('start_button')}</button>
    </div>
  </form>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .intro {
    max-width: 66ch;
    margin-bottom: 18px;
  }
  form,
  section {
    display: grid;
    gap: 14px;
  }
  .acts {
    margin-top: 10px;
  }
</style>
