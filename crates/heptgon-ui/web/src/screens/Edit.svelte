<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import SchemaFields from '../components/SchemaFields.svelte';
  import { ApiError, get, post } from '../lib/api';
  import { draftOf, editDraft, follow, formMessage, loadMessage, type Draft } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
  import { connectionFields, fields, type Field, type Schema } from '../lib/schema';
  import { session } from '../lib/session.svelte';
  import type { ConfigFile } from '../lib/types';

  type Values = Record<string, unknown>;
  type Item = { id: string; value: Values; editable: boolean };
  type Items = { connections: Item[]; sinks: Item[]; templates: string[] };

  /** Without `id` for a new entry. */
  let { kind, id }: { kind: 'connection' | 'sink'; id?: string } = $props();

  /** The sink types that the daemon knows. */
  const SINK_TYPES = ['mqtt-json', 'mqtt-sparkplug'];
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
  let said = $state.raw<{ text: () => string; fault: boolean }>();
  let saving = $state(false);
  let left = false;
  onDestroy(() => (left = true));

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
      stop = { message: t('yaml_missing'), config: true };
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
    } catch (e) {
      const error = e as ApiError;
      const line = (error.body as { line?: number } | undefined)?.line;
      const unparsable = error.code === 'unparsable';
      stop = { message: formMessage({ code: error.code, line }), config: unparsable, retry: !unparsable };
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

  /** Blocks of connectors that were left, to have them back on return. */
  const dropped: Values = {};

  function edit(next: Values) {
    said = undefined;
    const old = connector;
    const now = String(next.connector ?? '');
    if (which === 'connection' && now !== old) {
      const blocks = shape.find((f) => f.key === 'connector')!.choices!;
      next = { ...next };
      if (blocks.includes(old) && old in next) {
        dropped[old] = next[old];
        delete next[old];
      }
      if (blocks.includes(now) && now in dropped) next[now] = dropped[now];
    }
    value = next;
  }

  const object = (v: unknown): v is Values => typeof v === 'object' && v !== null && !Array.isArray(v);

  /**
   * `now`, but with what `was` loaded wherever it says the same: a number that the file writes as
   * `5.0` or `1_000` is not written anew. Gives back `was` itself when nothing differs.
   */
  function keep(was: unknown, now: unknown): unknown {
    if (was === now) return was;
    if (typeof was === 'string' && typeof now === 'number') {
      const same = was.trim() !== '' && Number(was.replaceAll('_', '')) === now;
      return same && Number.isSafeInteger(Math.trunc(now)) ? was : now;
    }
    if (Array.isArray(was) && Array.isArray(now)) {
      const out = now.map((v, i) => keep(was[i], v));
      return out.length === was.length && out.every((v, i) => v === was[i]) ? was : out;
    }
    if (object(was) && object(now)) {
      const keys = Object.keys(now);
      const out = Object.fromEntries(keys.map((k) => [k, keep(was[k], now[k])]));
      const same = keys.length === Object.keys(was).length && keys.every((k) => out[k] === was[k]);
      return same ? was : out;
    }
    return now;
  }

  const fault = (text: () => string) => (said = { text, fault: true });

  async function send(change: object) {
    const text = ready!.text;
    said = undefined;
    if (d.text !== text) return void fault(() => t('edit_moved'));
    saving = true;
    try {
      const answer = await post<{ text: string }>('/api/config/change', { text, change });
      // Who has gone elsewhere meanwhile is not pulled back, and nothing changes unseen.
      if (left) return;
      if (!editDraft(d, text, answer.text)) return void fault(() => t('edit_moved'));
      location.hash = '#yaml';
    } catch (e) {
      if (left) return;
      const { code, body } = e as ApiError;
      const refused = { code, line: (body as { line?: number } | undefined)?.line };
      if (code === 'flow_style' || code === 'would_change_more' || code === 'unparsable') {
        d.refused = refused;
        location.hash = '#yaml';
      } else {
        fault(() => formMessage(refused));
      }
    } finally {
      saving = false;
    }
  }

  function save(event: Event) {
    event.preventDefault();
    if (saving) return;
    const next = keep(ready!.start, value) as Values;
    if (wanted !== undefined && next === ready!.start) {
      said = { text: () => t('edit_no_change'), fault: false };
      return;
    }
    if (next.id === undefined || next.id === '') return void fault(() => t('edit_need_id'));
    send(
      wanted === undefined
        ? { op: 'add', kind: which, value: next }
        : { op: 'replace', kind: which, id: wanted, value: next },
    );
  }

  function remove() {
    if (saving || !confirm(t(`edit_remove_${which}`, { id: plain(wanted!) }))) return;
    send({ op: 'remove', kind: which, id: wanted });
  }

  const own = $derived(Array.isArray(value.points) ? (value.points as Values[]) : []);
  const running = $derived(
    value.template === undefined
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
  <form onsubmit={save} novalidate>
    <SchemaFields fields={shape} {value} onchange={edit} />

    {#if which === 'connection'}
      <!-- Task 6 puts its table here: `own` in, `edit({ ...value, points })` out. -->
      <section aria-labelledby="points">
        <h2 id="points">{t('edit_points')}</h2>
        <p class="soft">{t('edit_points_note')}</p>
        {#if value.template !== undefined}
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
        {:else if value.template === undefined}
          <p>{t('edit_no_points')}</p>
        {/if}
      </section>
    {/if}

    {#if said?.fault}<p class="f" role="alert"><Mark state="fault" />{said.text()}</p>{/if}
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
</style>
