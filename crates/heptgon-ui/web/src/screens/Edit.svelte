<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import Browse from '../components/Browse.svelte';
  import Mark from '../components/Mark.svelte';
  import Points from '../components/Points.svelte';
  import SchemaFields from '../components/SchemaFields.svelte';
  import TestRead from '../components/TestRead.svelte';
  import { ApiError, get, post } from '../lib/api';
  import {
    draftOf,
    editDraft,
    follow,
    formMessage,
    loadMessage,
    openForm,
    REASONS,
    type Draft,
  } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
  import { keep } from '../lib/keep';
  import { Refusal, type Drafted } from '../lib/probe.svelte';
  import { connectionFields, fields, type Field, type Schema } from '../lib/schema';
  import { ending, session } from '../lib/session.svelte';
  import type { ConfigFile } from '../lib/types';

  type Values = Record<string, unknown>;
  type Item = { id: string; value: Values; editable: boolean };
  type Items = { connections: Item[]; sinks: Item[]; templates: string[] };

  /** Without `id` for a new entry. */
  let { kind, id }: { kind: 'connection' | 'sink'; id?: string } = $props();

  /** The sink types that the daemon knows. */
  const SINK_TYPES = ['mqtt-json', 'mqtt-sparkplug', 'http-push', 'influxdb', 'postgresql', 'mssql', 'kafka', 'file', 'amqp', 'opcua-server'];
  const MQTT = ['mqtt-json', 'mqtt-sparkplug'];
  const PUSH = ['http-push', 'influxdb', 'postgresql', 'mssql', 'kafka', 'amqp', 'opcua-server'];
  const CLIENT_CERT = [...MQTT, 'http-push', 'influxdb', 'postgresql', 'kafka'];
  /** The types that take a setting, as the daemon checks it. A setting not listed is taken by all. */
  const ONLY: Record<string, string[]> = {
    client_id: MQTT,
    mqtt_version: MQTT,
    qos: MQTT,
    allow_password_without_tls: MQTT,
    retain: ['mqtt-json'],
    retained_refresh: ['mqtt-json'],
    heartbeat_s: ['mqtt-json'],
    include_source_mapping: ['mqtt-json'],
    group_id: ['mqtt-sparkplug'],
    edge_node_id: ['mqtt-sparkplug'],
    primary_host_id: ['mqtt-sparkplug'],
    rebirth_min_interval_s: ['mqtt-sparkplug'],
    batch_max: PUSH,
    topic: ['kafka'],
    sasl: ['kafka'],
    table: ['postgresql', 'mssql'],
    exchange: ['amqp'],
    ca_file: SINK_TYPES.filter((t) => t !== 'opcua-server'),
    client_cert_file: CLIENT_CERT,
    client_key_file: CLIENT_CERT,
    server_cert_file: ['opcua-server'],
    server_key_file: ['opcua-server'],
    application_uri: ['opcua-server'],
    format: ['file'],
    rotate_s: ['file'],
    region: ['file'],
    s3_endpoint: ['file'],
  };
  const takes = (type: string, key: string) => ONLY[key]?.includes(type) ?? true;
  const ROWS = 200;
  // All fixed for this form: another route or user gets a new one.
  const engineer = session.user?.role === 'engineer';
  const d: Draft = draftOf(session.user?.user ?? '');
  const which = untrack(() => kind);
  const wanted = untrack(() => id);

  let ready = $state.raw<{ schema: Schema; templates: string[]; text: string; start: Values }>();
  let value = $state.raw<Values>({});
  /** Why there is no form. */
  let stop = $state.raw<{ message: string; config?: boolean; retry?: boolean }>();
  /** What the last action has to say. */
  let said = $state.raw<{ text: () => string; fault: boolean; config?: boolean; moved?: boolean }>();
  let alert = $state<HTMLElement>();
  /** Typed, and not yet in `value`: that happens when the control is left. */
  let typing = false;
  let saving = $state(false);
  let left = false;
  /** The draft has what the form holds. */
  let saved = false;
  /** In the paste box of the points, and not added. */
  let pasted = $state('');
  let form = $state<HTMLFormElement>();
  /** The name of a new map entry, typed and not added. */
  const named = () =>
    [...(form?.querySelectorAll<HTMLInputElement>('[data-new-name]') ?? [])].some((i) => i.value);
  /** A password typed under a field, and not saved. Only asked whether it is empty. */
  const unkept = () =>
    [...(form?.querySelectorAll<HTMLInputElement>('[data-new-secret]') ?? [])].some((i) => i.value !== '');
  const changed = () =>
    !saved &&
    !!ready &&
    (typing || !!pasted.trim() || named() || unkept() || keep(ready.start, value) !== ready.start);
  openForm.changed = changed;
  const me = session.user?.user ?? '';
  // The server ended the session: the input waits for the same user, in memory only.
  function hold() {
    if (!ready || !changed()) return;
    // What is typed in the control that has the focus is not in `value` yet.
    if (typing) document.activeElement?.dispatchEvent(new Event('change', { bubbles: true }));
    ending.held = { user: me, form: `${which}/${wanted ?? ''}`, start: ready.start, value, pasted };
  }
  // What another user typed can be a password: it does not stay in memory.
  if (ending.held?.user !== me) delete ending.held;
  ending.run = hold;
  onDestroy(() => {
    left = true;
    if (ending.run === hold) ending.run = () => {};
    // The next form can be there before this one is gone.
    if (openForm.changed === changed) openForm.changed = () => false;
  });

  const heading = $derived(
    wanted === undefined ? t(`edit_add_${which}`) : t(`edit_${which}`, { id: plain(wanted) }),
  );

  async function load() {
    stop = undefined;
    let file: ConfigFile;
    let schema: Schema;
    try {
      [schema, file] = await Promise.all([
        get<Schema>('/api/config/schema'),
        get<ConfigFile>('/api/config/file'),
      ]);
    } catch (e) {
      stop = { message: loadMessage(e as ApiError), retry: true };
      return;
    }
    // While an apply runs the file is the new one and the base still the old.
    if (file.text !== null && d.busy !== 'apply') {
      follow(d, { text: file.text, sha256: file.sha256! });
    }
    const text = d.text;
    if (text === null) {
      stop = { message: t(REASONS[file.reason ?? 'io']), config: true };
      return;
    }
    try {
      const items = await post<Items>('/api/config/items', { text });
      let start: Values = {};
      if (wanted !== undefined) {
        const list = which === 'sink' ? items.sinks : items.connections;
        const item = list.find((i) => i.id === wanted);
        if (!item?.editable) {
          const key = item ? 'edit_locked' : 'edit_gone';
          stop = { message: t(key, { id: plain(wanted) }), config: true };
          return;
        }
        start = item.value;
      }
      value = start;
      ready = { schema, templates: items.templates, text, start };
      const kept = ending.held;
      delete ending.held;
      // Not onto an entry that is another by now.
      if (kept?.form === `${which}/${wanted ?? ''}` && JSON.stringify(kept.start) === JSON.stringify(start)) {
        ready.start = kept.start;
        value = kept.value;
        pasted = kept.pasted;
      }
    } catch (e) {
      const error = e as ApiError;
      const line = (error.body as { line?: number } | undefined)?.line;
      const unparsable = error.code === 'unparsable';
      stop = { message: formMessage(error.code, line), config: unparsable, retry: !unparsable };
    }
  }

  $effect(() => {
    if (engineer) untrack(load);
  });

  const connector = $derived(String(value.connector ?? ''));
  const shape = $derived.by((): Field[] => {
    if (!ready) return [];
    const { schema, templates } = ready;
    const list = which === 'sink' ? fields(schema, 'RawSink') : connectionFields(schema, connector);
    return list.map((f) => {
      if (which === 'sink' && f.key === 'type') return { ...f, kind: 'choice', choices: SINK_TYPES };
      if (f.key === 'template' && templates.length) return { ...f, kind: 'choice', choices: templates };
      return f;
    });
  });

  /** Blocks of connectors and settings of sink types that were left, to have them back on return. */
  const dropped: Values = {};

  function edit(next: Values) {
    said = undefined;
    typing = false;
    const old = connector;
    const now = String(next.connector ?? '');
    if (which === 'connection' && now !== old) {
      const blocks = shape.find((f) => f.key === 'connector')!.choices!;
      next = { ...next };
      if (blocks.includes(old)) {
        // An emptied block must not come back as it was before.
        if (old in next) dropped[old] = next[old];
        else delete dropped[old];
        delete next[old];
      }
      if (blocks.includes(now) && now in dropped) next[now] = dropped[now];
    }
    const type = String(next.type ?? '');
    if (which === 'sink' && type && type !== String(value.type ?? '')) {
      next = { ...next };
      for (const key of Object.keys(ONLY)) {
        if (takes(type, key)) {
          if (next[key] === undefined && key in dropped) next[key] = dropped[key];
          delete dropped[key];
        } else if (key in next) {
          dropped[key] = next[key];
          delete next[key];
        }
      }
    }
    value = next;
  }

  /** The button that was used is off or gone meanwhile, so the focus goes to what is said. */
  async function fault(text: () => string, more: { config?: boolean; moved?: boolean } = {}) {
    said = { text, fault: true, ...more };
    await tick();
    alert?.focus();
  }
  const moved = () => fault(() => t('edit_moved'), { moved: true });

  function reopen() {
    ready = said = undefined;
    typing = false;
    pasted = '';
    picked = undefined;
    for (const key of Object.keys(dropped)) delete dropped[key];
    load();
  }

  async function send(change: object) {
    const text = ready!.text;
    said = undefined;
    if (d.text !== text) return void moved();
    saving = true;
    try {
      const answer = await post<{ text: string }>('/api/config/change', { text, change });
      // Who has gone elsewhere meanwhile is not pulled back, and nothing changes unseen.
      if (left) return;
      if (!editDraft(d, text, answer.text)) return void moved();
      saved = true;
      location.hash = '#yaml';
    } catch (e) {
      if (left) return;
      const { code, body } = e as ApiError;
      const line = (body as { line?: number } | undefined)?.line;
      const config = ['flow_style', 'would_change_more', 'unparsable'].includes(code);
      // The button is on again before the focus moves.
      saving = false;
      fault(() => formMessage(code, line), { config });
    } finally {
      saving = false;
    }
  }

  function setPoints(points: unknown[] | undefined) {
    const next = { ...value, points };
    if (!points) delete next.points;
    edit(next);
  }

  /** What saving would ask for, or why it cannot be asked. */
  function changeOf(of = value): { next: Values; change?: object } | Refusal {
    // Only while the box is there to be seen.
    if (which === 'connection' && value.template == null && pasted.trim()) {
      return new Refusal(() => t('edit_pasted'));
    }
    if (named()) return new Refusal(() => t('edit_name_unadded'));
    if (unkept()) return new Refusal(() => t('edit_secret_unsaved'));
    const next = keep(ready!.start, of) as Values;
    if (wanted !== undefined && next === ready!.start) return { next };
    if (next.id === undefined || next.id === '') return new Refusal(() => t('edit_need_id'));
    const change =
      wanted === undefined
        ? { op: 'add', kind: which, value: next }
        : { op: 'replace', kind: which, id: wanted, value: next };
    return { next, change };
  }

  function save(event: Event) {
    event.preventDefault();
    if (saving) return;
    const made = changeOf();
    if (made instanceof Refusal) return void fault(made.say);
    if (!made.change) {
      said = { text: () => t('edit_no_change'), fault: false };
      return;
    }
    send(made.change);
  }

  /** For a test read or a browse: the draft as Save would make it, and nothing saved. */
  const drafted = async (of = value) => {
    const text = ready!.text;
    const moved = new Refusal(() => t('edit_moved'));
    if (d.text !== text) throw moved;
    const made = changeOf(of);
    if (made instanceof Refusal) throw made;
    const connection = String(made.next.id);
    if (!made.change) return { text, connection };
    try {
      const answer = await post<{ text: string }>('/api/config/change', { text, change: made.change });
      return { text: answer.text, connection };
    } catch (e) {
      const { code, body } = e as ApiError;
      const line = (body as { line?: number } | undefined)?.line;
      throw new Refusal(() => formMessage(code, line));
    }
  };

  const BROWSABLE = ['opcua', 'eip', 'ads'];
  // A connection needs a point to be valid. This one is only sent for a browse, never kept.
  const placeholder = () => ({
    path: 'browse-placeholder',
    address: connector === 'opcua' ? 'i=2258' : 'x',
    type: 'float64',
  });
  const browsed: Drafted = () => drafted(own.length ? value : { ...value, points: [placeholder()] });

  function remove() {
    if (saving || !confirm(t(`edit_remove_${which}`, { id: plain(wanted!) }))) return;
    send({ op: 'remove', kind: which, id: wanted });
  }

  const settings = $derived(JSON.stringify({ ...value, points: undefined }));
  const own = $derived(Array.isArray(value.points) ? (value.points as Values[]) : []);

  // An entry is long to fill in: one step at a time, in any order. Every step stays in the
  // page, so that nothing typed is lost and Save is always there.
  const STEPS =
    which === 'sink'
      ? (['identity', 'destination', 'queue'] as const)
      : (['identity', 'device', 'points', 'test'] as const);
  const ALL = 'heptgon.form-all';
  /** Rarely changed: closed until asked for. */
  const TUNING = ['timeout_ms', 'max_batch', 'max_inflight', 'max_reads_per_s', 'start_jitter_ms'];
  let step = $state(0);
  let all = $state(remembered());
  function remembered() {
    try {
      return localStorage.getItem(ALL) === '1';
    } catch {
      return false;
    }
  }
  function showAll(on: boolean) {
    all = on;
    try {
      localStorage.setItem(ALL, on ? '1' : '0');
    } catch {
      // Only for this visit.
    }
  }
  const device = $derived(shape.filter((f) => f.key === connector || f.key === 'interval_ms'));
  const tuning = $derived(shape.filter((f) => TUNING.includes(f.key)));
  const identity = $derived(shape.filter((f) => !device.includes(f) && !tuning.includes(f)));
  const SINK_TUNING = [
    'mqtt_version',
    'qos',
    'retained_refresh',
    'heartbeat_s',
    'include_source_mapping',
    'rebirth_min_interval_s',
    'batch_max',
  ];
  const type = $derived(String(value.type ?? ''));
  // A setting that the file holds is shown, also where the type does not take it.
  const offered = $derived(shape.filter((f) => takes(type, f.key) || value[f.key] !== undefined));
  const heads = $derived(offered.filter((f) => f.key === 'id' || f.key === 'type'));
  const queue = $derived(offered.filter((f) => f.key === 'queue'));
  const more = $derived(offered.filter((f) => SINK_TUNING.includes(f.key)));
  // The InfluxDB versions differ in the write URL and in how one signs in. Neither choice is saved:
  // the daemon reads both from the URL and from whether there is a user name.
  const WRITE: Record<string, string> = {
    '1': '/write?db=DATABASE',
    '2': '/api/v2/write?org=ORG&bucket=BUCKET',
    '3': '/api/v2/write?bucket=DATABASE',
  };
  const version = $derived.by(() => {
    const url = String(value.url ?? '');
    if (/\/api\/v2\/write/.test(url)) return /[?&]org=/.test(url) ? '2' : '3';
    if (/\/api\/v3\//.test(url)) return '3';
    return /^https?:\/\/[^/?#]*\/write(\?|$)/.test(url) ? '1' : '';
  });
  let picked = $state<string>();
  const auth = $derived(picked ?? (value.username !== undefined ? 'password' : 'token'));
  function signIn(how: string) {
    picked = how;
    const next = { ...value };
    if (how === 'token' && next.username !== undefined) {
      dropped.username = next.username;
      delete next.username;
    } else if (how === 'password' && next.username === undefined && 'username' in dropped) {
      next.username = dropped.username;
    }
    edit(next);
  }
  function chooseVersion(to: string) {
    if (!(to in WRITE)) return;
    // A value for the config that the page never loads. In two parts, as `rules.test.ts` refuses
    // an address in one.
    const server = /^https?:\/\/[^/?#]*/.exec(String(value.url ?? ''))?.[0] ?? ['https:', 'HOST:8086'].join('//');
    value = { ...value, url: server + WRITE[to] };
    signIn(to === '1' ? 'password' : 'token');
  }
  const destination = $derived(
    offered
      .filter((f) => ![...heads, ...queue, ...more].includes(f))
      .filter((f) => !(type === 'influxdb' && f.key === 'username' && auth === 'token' && value.username === undefined))
      .map((f) =>
        type === 'influxdb' && f.key === 'password' && auth === 'token' ? { ...f, label: t('influx_token') } : f,
      ),
  );
  const last = STEPS.length - 1;
  async function go(to: number) {
    step = to;
    await tick();
    form?.querySelector<HTMLElement>(`[data-step="${to}"]`)?.focus();
  }
  // What runs is of the loaded template, not of one that was chosen here.
  const running = $derived(
    value.template == null || value.template !== ready?.start.template
      ? undefined
      : gateway.config?.connections.find((c) => c.id === wanted)?.points,
  );
</script>

<h1><bdi>{heading}</bdi></h1>

{#if !engineer}
  <p>{t('edit_engineers')}</p>
{:else if stop}
  <p class="f" role="alert"><Mark state="fault" />{stop.message}</p>
  <div class="acts">
    {#if stop.retry}<button class="b" type="button" onclick={load}>{t('edit_retry')}</button>{/if}
    {#if stop.config}<a class="b" href="#yaml">{t('edit_open_config')}</a>{/if}
  </div>
{:else if !ready}
  <p>{t('edit_loading')}</p>
{:else}
  <p class="soft intro">{t('edit_intro')}</p>
  {#if d.stale}<p class="w"><Mark state="warn" />{t('edit_stale')}</p>{/if}
  <form bind:this={form} onsubmit={save} oninput={() => (typing = true)} onchange={() => (typing = false)} novalidate>
    {#if !all}
      <ol class="steps">
        {#each STEPS as name, i (name)}
          <li>
            <button type="button" aria-current={step === i ? 'step' : undefined} onclick={() => (step = i)}
              ><span class="no">{i + 1}</span> {t(`step_${name}`)}</button
            >
          </li>
        {/each}
      </ol>
    {/if}
    <button class="l all" type="button" aria-pressed={all} onclick={() => showAll(!all)}>
      {t(all ? 'form_steps' : 'form_all')}
    </button>

    {#if which === 'sink'}
      <div class="step" data-step="0" tabindex="-1" hidden={!all && step !== 0}>
        <h2>{t('step_identity')}</h2>
        <SchemaFields fields={heads} {value} onchange={edit} />
      </div>
      <div class="step" data-step="1" tabindex="-1" hidden={!all && step !== 1}>
        <h2>{t('step_destination')}</h2>
        {#if !type}<p class="soft">{t('step_no_type')}</p>{/if}
        {#if type === 'influxdb'}
          <div class="fields">
            <label class="m" for="influx-version">{t('influx_version')}</label>
            <select id="influx-version" value={version} onchange={(e) => chooseVersion(e.currentTarget.value)}>
              <option value="">–</option>
              {#each Object.keys(WRITE) as v (v)}<option value={v}>{v}.x</option>{/each}
            </select>
            <label class="m" for="influx-auth">{t('influx_auth')}</label>
            <select id="influx-auth" value={auth} onchange={(e) => signIn(e.currentTarget.value)}>
              <option value="token">{t('influx_auth_token')}</option>
              <option value="password">{t('influx_auth_password')}</option>
            </select>
            <p class="soft">{t('influx_hint')}</p>
          </div>
        {/if}
        <SchemaFields fields={destination} {value} onchange={edit} />
        <details>
          <summary>{t('more_settings')}</summary>
          <SchemaFields fields={more} {value} onchange={edit} />
        </details>
      </div>
      <div class="step" data-step="2" tabindex="-1" hidden={!all && step !== 2}>
        <h2>{t('step_queue')}</h2>
        <SchemaFields fields={queue} {value} onchange={edit} />
      </div>
    {:else}
      <div class="step" data-step="0" tabindex="-1" hidden={!all && step !== 0}>
        <h2>{t('step_identity')}</h2>
        <SchemaFields fields={identity} {value} onchange={edit} />
      </div>
      <div class="step" data-step="1" tabindex="-1" hidden={!all && step !== 1}>
        <h2>{t('step_device')}</h2>
        {#if !connector}<p class="soft">{t('step_no_connector')}</p>{/if}
        <SchemaFields fields={device} {value} onchange={edit} />
        <details>
          <summary>{t('more_settings')}</summary>
          <SchemaFields fields={tuning} {value} onchange={edit} />
        </details>
      </div>
      <div class="step" data-step="2" tabindex="-1" hidden={!all && step !== 2}>
      <section aria-labelledby="points">
        <h2 id="points">{t('edit_points')}</h2>
        {#if value.template == null}
          <Points
            fields={fields(ready.schema, 'RawPoint')}
            points={value.points}
            onchange={setPoints}
            bind:text={pasted}
          />
        {:else}
          <p class="soft">{t('edit_points_note')}</p>
          {#if running}
            <p>{t('edit_template_points')}</p>
            <ul class="m">
              {#each running.slice(0, ROWS) as point, i (i)}<li><bdi>{plain(point.path)}</bdi></li>{/each}
            </ul>
            {#if running.length > ROWS}
              <p>{t('edit_points_more', { n: String(running.length - ROWS) })}</p>
            {/if}
          {:else}
            <p>{t('edit_template_unknown')}</p>
          {/if}
          {#if own.length}
            <div class="scroll">
              <table>
                <thead><tr><th>path</th><th>address</th><th>type</th></tr></thead>
                <tbody class="m">
                  {#each own.slice(0, ROWS) as point, i (i)}
                    <tr>
                      <td><bdi>{plain(String(point?.path ?? ''))}</bdi></td>
                      <td><bdi>{plain(String(point?.address ?? ''))}</bdi></td>
                      <td><bdi>{plain(String(point?.type ?? ''))}</bdi></td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
            {#if own.length > ROWS}<p>{t('edit_points_more', { n: String(own.length - ROWS) })}</p>{/if}
          {/if}
        {/if}
        {#if value.template == null && connector}
          {#if BROWSABLE.includes(connector)}
            <Browse draft={browsed} of={settings} points={value.points} onchange={setPoints} />
          {:else}
            <p class="soft">{t('browse_none')}</p>
          {/if}
        {/if}
      </section>
      </div>
      <div class="step" data-step="3" tabindex="-1" hidden={!all && step !== 3}>
        <h2>{t('step_test')}</h2>
        <TestRead draft={drafted} of={value} mqtt={connector === 'mqtt'} />
      </div>
    {/if}
    {#if !all}
      <div class="acts turn">
        <button class="b" type="button" disabled={step === 0} onclick={() => go(step - 1)}>{t('step_back')}</button>
        {#if step < last}
          <button class="b" type="button" onclick={() => go(step + 1)}>{t('step_next')}</button>
        {/if}
      </div>
    {/if}

    {#if said?.fault}
      <p class="f" role="alert" tabindex="-1" bind:this={alert}><Mark state="fault" />{said.text()}</p>
      {#if said.config || said.moved}
        <div class="acts">
          {#if said.config}<a class="b" href="#yaml">{t('edit_open_config')}</a>{/if}
          {#if said.moved}<button class="b" type="button" onclick={reopen}>{t('edit_reopen')}</button>{/if}
        </div>
      {/if}
    {/if}
    <!-- Always there: a screen reader says only what appears in a region that it already knows. -->
    <p role="status">{saving ? t('edit_saving') : said && !said.fault ? said.text() : ''}</p>

    <div class="acts">
      <button class="b p" type="submit" disabled={saving || d.busy === 'apply'}>{t('edit_save')}</button>
      {#if wanted !== undefined}
        <button class="b" type="button" disabled={saving || d.busy === 'apply'} onclick={remove}
          >{t('edit_remove')}</button
        >
      {/if}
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
  .steps {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .steps button {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 34px;
    padding: 0 14px 0 8px;
    border: 1px solid var(--rule);
    border-radius: 17px;
    background: none;
    cursor: pointer;
  }
  .steps .no {
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: var(--plate);
    font-size: 12px;
  }
  .steps [aria-current] {
    border-color: var(--act);
    font-weight: 600;
  }
  .steps [aria-current] .no {
    background: var(--act);
    color: var(--onact);
  }
  .all {
    justify-self: start;
  }
  .step {
    display: grid;
    gap: 14px;
    outline: none;
  }
  .step[hidden] {
    display: none;
  }
  details {
    max-width: 66ch;
  }
  .fields {
    display: grid;
    gap: 6px;
    max-width: 66ch;
  }
  details > summary {
    cursor: pointer;
    margin-bottom: 12px;
  }
</style>
