<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import { ApiError, post } from '../lib/api';
  import { formMessage } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { keep, object } from '../lib/keep';
  import { asCsv } from '../lib/paste';
  import { readValue, type Field } from '../lib/schema';
  import Mark from './Mark.svelte';
  import ScriptEditor from './ScriptEditor.svelte';

  type Values = Record<string, unknown>;
  /** `undefined` for no points. A point that was not touched is the object that came in. */
  let {
    fields,
    points,
    onchange,
    text = $bindable(''),
  }: {
    fields: Field[];
    points: unknown;
    onchange: (points: unknown[] | undefined) => void;
    /** Pasted and not yet added: the form asks before it is left. */
    text?: string;
  } = $props();

  const ROWS = 200;
  /** `MAX_CONFIG_BYTES` of the server. */
  const LIMIT = 1_048_576;

  /** The schema has them in the order of the alphabet. */
  const FIRST = ['path', 'address', 'type', 'dataset'];
  const rank = (f: Field) => FIRST.indexOf(f.key) + 1 || FIRST.length + 1;
  const every = untrack(() => fields)
    // Code and a map do not fit a cell: a script has its own editor.
    .filter((f) => f.key !== 'script')
    .toSorted((a, b) => rank(a) - rank(b))
    .flatMap((f) =>
      f.fields
        ? f.fields.map((sub) => ({ name: `${f.key}.${sub.key}`, group: f.key, f: sub }))
        : [{ name: f.key, group: '', f }],
    );
  /** Every point has these. The others are chosen. */
  const CORE = ['path', 'address', 'type'];
  /** Change a value on its way, before it is published. */
  const PROCESS = ['bit', 'scale', 'deadband', 'range', 'sample', 'aggregate', 'filter', 'expression', 'oee', 'alarm'];
  const optional = untrack(() => fields)
    .map((f) => f.key)
    .filter((key) => !CORE.includes(key) && key !== 'script');
  const groups = [
    { label: 'columns_process' as const, keys: optional.filter((k) => PROCESS.includes(k)) },
    { label: 'columns_other' as const, keys: optional.filter((k) => !PROCESS.includes(k)) },
  ].filter((g) => g.keys.length);
  const COLUMNS = 'heptgon.point-columns';
  let picked = $state.raw<Record<string, boolean>>(remembered());
  function remembered(): Record<string, boolean> {
    try {
      const kept: unknown = JSON.parse(localStorage.getItem(COLUMNS) ?? '{}');
      return typeof kept === 'object' && kept !== null ? (kept as Record<string, boolean>) : {};
    } catch {
      return {};
    }
  }
  function pick(key: string, on: boolean) {
    picked = { ...picked, [key]: on };
    try {
      localStorage.setItem(COLUMNS, JSON.stringify(picked));
    } catch {
      // Only for this visit.
    }
  }
  const block = (v: unknown): Values => (object(v) ? v : {});
  /** As the gateway names the point: its dataset is the first level. */
  const pathOf = (p: unknown) => [block(p).dataset, block(p).path ?? ''].filter((part) => part !== undefined).join('/');
  const own = $derived(Array.isArray(points) ? (points as unknown[]) : []);

  /** What a changed point was when it was loaded. */
  const origins = new WeakMap<object, unknown>();

  const datasetOf = (p: unknown) => String(block(p).dataset ?? '');
  /** Named here and, so far, without a point: the config cannot hold such a dataset. */
  let made = $state.raw<string[]>([]);
  let datasetName = $state('');
  const names = $derived([...new Set([...own.map(datasetOf).filter(Boolean), ...made])]);
  const empty = $derived(names.filter((name) => !own.some((p) => datasetOf(p) === name)));

  let query = $state('');
  let page = $state(0);
  /** Goes up when rows are added, removed or replaced. */
  let revision = $state(0);
  const count = $derived(own.length);
  /** Keys that a point has, and so are shown unless they were hidden. Not per edit of a cell. */
  const filled = $derived.by(() => {
    void [revision, count];
    return untrack(
      () =>
        new Set([...own.flatMap((p) => Object.keys(block(p))), ...(made.length ? ['dataset'] : [])]),
    );
  });
  const chosen = (key: string) => CORE.includes(key) || (picked[key] ?? filled.has(key));
  const columns = $derived(every.filter((c) => chosen(c.group || c.f.key)));
  // Not per edit of a cell: a row does not vanish while its path is being changed.
  const listed = $derived.by(() => {
    void [revision, count];
    const needle = query.toLowerCase();
    return untrack(() => {
      const groups = new Map<number, string>();
      const out: number[] = [];
      own.forEach((p, i) => {
        if (needle && !pathOf(p).toLowerCase().includes(needle)) return;
        groups.set(i, datasetOf(p));
        out.push(i);
      });
      // Points without a dataset first, then one block for each dataset.
      const order = ['', ...names];
      out.sort((a, b) => order.indexOf(groups.get(a)!) - order.indexOf(groups.get(b)!));
      return { out, groups };
    });
  });
  const matches = $derived(listed.out);
  /** The heading above the row at `r`, when a new block starts there. */
  const heading = (r: number) => {
    if (!names.length) return undefined;
    const group = listed.groups.get(rows[r]!)!;
    return r === 0 || group !== listed.groups.get(rows[r - 1]!) ? group : undefined;
  };
  const pages = $derived(Math.max(1, Math.ceil(matches.length / ROWS)));
  const current = $derived(Math.min(page, pages - 1));
  const rows = $derived(matches.slice(current * ROWS, (current + 1) * ROWS));

  /** The row whose script is open. */
  let scripted = $state<number>();
  let table = $state<HTMLTableElement>();
  let adder: HTMLButtonElement;

  function put(next: unknown[]) {
    onchange(next.length ? next : undefined);
  }

  function setCell(i: number, group: string, f: Field, typed: string) {
    const was = block(own[i]);
    const next = { ...was };
    const target = group ? { ...block(was[group]) } : next;
    const value = readValue(f, typed) ?? (f.required && !group ? '' : undefined);
    if (value === undefined) delete target[f.key];
    else target[f.key] = value;
    if (group) {
      if (Object.keys(target).length) next[group] = target;
      else delete next[group];
    }
    const origin = origins.get(was) ?? own[i];
    const kept = keep(origin, next) as Values;
    if (kept !== origin) origins.set(kept, origin);
    put(own.with(i, kept));
    // The row moves to the block of its new dataset.
    if (f.key === 'dataset') revision++;
  }

  /** Shows the row and gives its control the focus. */
  async function show(i: number, control = '[data-cell]') {
    await tick();
    const at = matches.indexOf(i);
    if (at >= 0) page = Math.floor(at / ROWS);
    await tick();
    const row = table?.querySelector(`[data-row="${i}"]`);
    (row?.querySelector<HTMLElement>(control) ?? adder).focus();
  }

  function insert(at: number, point: Values) {
    put(own.toSpliced(at, 0, point));
    scripted = undefined;
    revision++;
    show(at);
  }

  function add() {
    query = '';
    insert(own.length, { path: '', address: '', type: '' });
  }

  function addTo(dataset: string) {
    query = '';
    const last = own.findLastIndex((p) => datasetOf(p) === dataset);
    insert(last < 0 ? own.length : last + 1, { dataset, path: '', address: '', type: '' });
  }

  function addDataset() {
    const name = datasetName.trim();
    said = undefined;
    if (!name || /[/+#]/.test(name)) return void fault(() => t('points_dataset_bad'));
    if (names.includes(name)) return void fault(() => t('points_dataset_taken'));
    made = [...made, name];
    datasetName = '';
    revision++;
  }

  function duplicate(i: number) {
    // The copy has to be seen.
    query = '';
    const paths = new Set(own.map(pathOf));
    const base = `${String(block(own[i]).path ?? '')}_copy`;
    let path = base;
    for (let n = 2; paths.has(pathOf({ ...block(own[i]), path })); n++) path = base + n;
    insert(i + 1, { ...block(own[i]), path });
  }

  function remove(i: number) {
    const at = matches.indexOf(i);
    put(own.toSpliced(i, 1));
    scripted = undefined;
    revision++;
    // No match left: `show` finds no row and takes the button that adds one.
    show(matches[Math.min(at, matches.length - 1)] ?? -1, '.delete');
  }

  function move(event: KeyboardEvent) {
    const { key, shiftKey } = event;
    if (event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return;
    const input = event.target as HTMLInputElement;
    let [row, column] = input.dataset.cell!.split(',').map(Number) as [number, number];
    if (key === 'Enter') {
      // It must not send the form.
      event.preventDefault();
      row += shiftKey ? -1 : 1;
    } else if (shiftKey) return;
    else if (key === 'ArrowUp') row--;
    else if (key === 'ArrowDown') row++;
    // Left and right belong to the text until the caret is at its end.
    else if (key === 'ArrowLeft' && input.selectionEnd === 0) column--;
    else if (key === 'ArrowRight' && input.selectionStart === input.value.length) column++;
    else return;
    const target = table!.querySelector<HTMLInputElement>(`[data-cell="${row},${column}"]`);
    if (!target) return;
    event.preventDefault();
    target.focus();
    target.select();
  }

  let busy = $state(false);
  let said = $state.raw<{ text: () => string; fault: boolean; warn?: boolean }>();
  let alert = $state<HTMLElement>();
  let gone = false;
  onDestroy(() => (gone = true));

  async function fault(message: () => string) {
    said = { text: message, fault: true };
    await tick();
    alert?.focus();
  }

  async function choose(input: HTMLInputElement) {
    const file = input.files?.[0];
    if (!file) return;
    said = undefined;
    try {
      if (file.size > LIMIT) return void fault(() => formMessage('too_large'));
      const kind = /\.(sdf|xlsx|db)$/i.exec(file.name)?.[1]?.toLowerCase();
      if (kind) return await takeTia(kind, file);
      text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
    } catch {
      fault(() => t('points_not_text'));
    } finally {
      // The same file can be chosen again.
      input.value = '';
    }
  }

  let dbNumber = $state('');

  /** A file of TIA Portal is turned into CSV, which is then added like any other. */
  async function takeTia(kind: string, file: File) {
    const db_number = Number(dbNumber);
    if (kind === 'db' && !(Number.isInteger(db_number) && db_number > 0 && db_number < 65536))
      return void fault(() => t('points_db_number_missing'));
    const bytes = new Uint8Array(await file.arrayBuffer());
    let binary = '';
    for (const byte of bytes) binary += String.fromCharCode(byte);
    try {
      const answer = await post<{ csv: string; skipped: string[] }>('/api/config/tia', {
        kind,
        data: btoa(binary),
        ...(kind === 'db' ? { db_number } : {}),
      });
      if (gone) return;
      text = answer.csv;
      const n = String(answer.skipped.length);
      const first = plain(answer.skipped[0] ?? '');
      said = {
        text: () =>
          t('points_tia_read') + (answer.skipped.length ? ` ${t('points_tia_skipped', { n, first })}` : ''),
        fault: false,
        warn: answer.skipped.length > 0,
      };
    } catch (e) {
      fault(refusal(e));
    }
  }

  /** What the server said against a list of points. */
  function refusal(e: unknown): () => string {
    const { code, body } = e as ApiError;
    const message = (body as { message?: string } | undefined)?.message;
    return () =>
      code === 'csv' ? t('points_csv_error', { message: plain(message ?? '') }) : formMessage(code);
  }

  async function take(replace: boolean) {
    if (busy) return;
    said = undefined;
    if (!text.trim()) return void fault(() => t('points_nothing'));
    if (replace && own.length && !confirm(t('points_replace_confirm', { n: String(own.length) })))
      return;
    busy = true;
    try {
      const answer = await post<{ points: unknown[] }>('/api/config/csv', { csv: asCsv(text) });
      if (gone) return;
      const first = replace ? 0 : own.length;
      const paths = new Set(replace ? [] : own.map(pathOf));
      let same = 0;
      for (const point of answer.points) {
        if (paths.has(pathOf(point))) same++;
        paths.add(pathOf(point));
      }
      put(replace ? answer.points : [...own, ...answer.points]);
      if (replace) scripted = undefined;
      revision++;
      query = '';
      page = Math.floor(first / ROWS);
      text = '';
      const n = String(answer.points.length);
      said = {
        text: () =>
          t('points_taken', { n }) + (same ? ` ${t('points_same_path', { n: String(same) })}` : ''),
        fault: false,
        warn: same > 0,
      };
    } catch (e) {
      busy = false;
      fault(refusal(e));
    } finally {
      busy = false;
    }
  }

  /** What is typed around the table is not part of the form until it changes the points. */
  const quiet = (event: Event) => event.stopPropagation();
  const noSend = (event: KeyboardEvent) => {
    if (event.key === 'Enter') event.preventDefault();
  };
</script>

<details class="choose" oninput={quiet} onchange={quiet}>
  <summary>{t('columns')}</summary>
  <p class="soft">{t('columns_hint')}</p>
  {#each groups as g (g.label)}
    <fieldset>
      <legend>{t(g.label)}</legend>
      {#each g.keys as key (key)}
        <button type="button" class="b m" aria-pressed={chosen(key)} onclick={() => pick(key, !chosen(key))}>{key}</button>
      {/each}
    </fieldset>
  {/each}
</details>

{#if own.length || made.length}
  <div class="bar" oninput={quiet} onchange={quiet}>
    <div class="field">
      <label for="points-filter">{t('points_filter')}</label>
      <input
        id="points-filter"
        autocomplete="off"
        spellcheck="false"
        value={query}
        onkeydown={noSend}
        oninput={(e) => {
          query = e.currentTarget.value;
          page = 0;
        }}
      />
    </div>
    <p role="status">
      {t('points_shown', {
        from: String(rows.length ? current * ROWS + 1 : 0),
        to: String(current * ROWS + rows.length),
        n: String(matches.length),
        all: String(own.length),
      })}
    </p>
    {#if pages > 1}
      <div class="acts">
        <button
          class="b"
          type="button"
          aria-disabled={current === 0}
          onclick={() => (page = Math.max(0, current - 1))}
        >
          {t('points_previous')}
        </button>
        <label for="points-page">{t('points_page', { pages: String(pages) })}</label>
        <input
          id="points-page"
          class="page"
          inputmode="numeric"
          autocomplete="off"
          value={current + 1}
          onkeydown={(e) => {
            noSend(e);
            if (e.key === 'Enter') e.currentTarget.blur();
          }}
          onchange={(e) => {
            const n = Math.trunc(Number(e.currentTarget.value));
            if (n >= 1) page = Math.min(n, pages) - 1;
            e.currentTarget.value = String(Math.min(page, pages - 1) + 1);
          }}
        />
        <button
          class="b"
          type="button"
          aria-disabled={current === pages - 1}
          onclick={() => (page = Math.min(pages - 1, current + 1))}>{t('points_next')}</button
        >
      </div>
    {/if}
  </div>

  <div class="scroll">
    <table bind:this={table} aria-labelledby="points">
      <thead>
        <tr>
          <th scope="col">{t('points_row')}</th>
          {#each columns as c (c.name)}<th scope="col" class="m">{c.name}</th>{/each}
          <th scope="col"><span class="unseen">{t('points_actions')}</span></th>
        </tr>
      </thead>
      <tbody>
        {#each rows as i, r (i)}
          {const point = $derived(block(own[i]))}
          {const group = $derived(heading(r))}
          {#if group !== undefined}
            <tr class="group">
              <th scope="rowgroup" colspan={columns.length + 2}>
                {group || t('points_dataset_none')}
                {#if group}
                  <button type="button" class="l" onclick={() => addTo(group)}>
                    {t('points_dataset_add_point', { name: group })}
                  </button>
                {/if}
              </th>
            </tr>
          {/if}
          <tr data-row={i}>
            <th scope="row" class="n">{i + 1}</th>
            {#each columns as c, k (c.name)}
              {const cell = $derived(String((c.group ? block(point[c.group]) : point)[c.f.key] ?? ''))}
              <td>
                {#if cell.includes('\n')}
                  <!-- A one-line input would drop the line breaks. The arrows stay in the text. -->
                  <textarea
                    class="m"
                    rows="3"
                    data-cell="{r},{k}"
                    aria-label={t('points_cell', { column: c.name, n: String(i + 1) })}
                    spellcheck="false"
                    value={cell}
                    onchange={(e) => setCell(i, c.group, c.f, e.currentTarget.value)}
                  ></textarea>
                {:else}
                <input
                  class={['m', !c.group && c.f.kind !== 'number' && 'wide']}
                  data-cell="{r},{k}"
                  aria-label={t('points_cell', { column: c.name, n: String(i + 1) })}
                  autocomplete="off"
                  spellcheck="false"
                  inputmode={c.f.kind === 'number' ? (c.f.integer ? 'numeric' : 'decimal') : undefined}
                  value={cell}
                  onkeydown={move}
                  onchange={(e) => setCell(i, c.group, c.f, e.currentTarget.value)}
                />
                {/if}
              </td>
            {/each}
            <td class="do">
              <button type="button" class="l" onclick={() => (scripted = i)}>
                {t('script_open')} <span class="unseen">{t('points_of_row', { n: String(i + 1) })}</span>
              </button>
              <button type="button" class="l" onclick={() => duplicate(i)}>
                {t('points_duplicate')} <span class="unseen">{t('points_of_row', { n: String(i + 1) })}</span>
              </button>
              <button type="button" class="l delete" onclick={() => remove(i)}>
                {t('points_delete')} <span class="unseen">{t('points_of_row', { n: String(i + 1) })}</span>
              </button>
            </td>
          </tr>
        {/each}
        {#if !query && current === pages - 1}
          {#each empty as name (name)}
            <tr class="group">
              <th scope="rowgroup" colspan={columns.length + 2}>
                {name}
                <button type="button" class="l" onclick={() => addTo(name)}>
                  {t('points_dataset_add_point', { name })}
                </button>
                <span class="soft">{t('points_dataset_empty')}</span>
              </th>
            </tr>
          {/each}
        {/if}
      </tbody>
    </table>
  </div>
{:else}
  <p>{t('edit_no_points')}</p>
{/if}

{#if scripted !== undefined && own[scripted]}
  <div oninput={quiet} onchange={quiet}>
    {#key scripted}
      <ScriptEditor
        point={block(own[scripted])}
        name={pathOf(own[scripted])}
        onchange={(next) => put(own.with(scripted!, next))}
        onclose={() => (scripted = undefined)}
      />
    {/key}
  </div>
{/if}

<div class="acts">
  <button class="b" type="button" bind:this={adder} onclick={add}>{t('points_add')}</button>
</div>

<div class="dataset" oninput={quiet} onchange={quiet}>
  <div class="field">
    <label for="points-dataset">{t('points_dataset_name')}</label>
    <input
      id="points-dataset"
      class="m"
      autocomplete="off"
      spellcheck="false"
      bind:value={datasetName}
      onkeydown={(e) => {
        noSend(e);
        if (e.key === 'Enter') addDataset();
      }}
    />
  </div>
  <button class="b" type="button" onclick={addDataset}>{t('points_dataset_add')}</button>
</div>

<details class="import" oninput={quiet} onchange={quiet}>
  <summary>{t('import_points')}</summary>
  <div class="field">
    <label for="points-paste">{t('points_paste')}</label>
    <textarea id="points-paste" class="m" rows="4" wrap="off" spellcheck="false" bind:value={text}
    ></textarea>
  </div>
  <div class="field">
    <label for="points-file">{t('points_file')}</label>
    <input
      id="points-file"
      type="file"
      accept=".csv,text/csv,.sdf,.xlsx,.db"
      onchange={(e) => choose(e.currentTarget)}
    />
  </div>
  <div class="field">
    <label for="points-db">{t('points_db_number')}</label>
    <input id="points-db" class="m" inputmode="numeric" autocomplete="off" onkeydown={noSend} bind:value={dbNumber} />
  </div>
  <div class="acts">
    <button class="b" type="button" aria-disabled={busy} onclick={() => take(false)}>{t('points_append')}</button>
    <button class="b" type="button" aria-disabled={busy} onclick={() => take(true)}>{t('points_replace')}</button>
  </div>
  {#if said?.fault}
    <p class="f" role="alert" tabindex="-1" bind:this={alert}><Mark state="fault" />{said.text()}</p>
  {/if}
  <p role="status" class={{ w: said?.warn }}>{said && !said.fault ? said.text() : ''}</p>
</details>

<style>
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px 24px;
  }
  .bar .acts {
    align-items: center;
  }
  input.page {
    width: 6em;
  }
  td {
    padding: 4px;
  }
  td input {
    width: 7em;
  }
  td input.wide {
    width: 12em;
  }
  td.do {
    white-space: nowrap;
  }
  td.do button {
    margin-inline-end: 12px;
  }
  .dataset {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 10px;
  }
  tr.group th {
    text-align: left;
    padding-top: 14px;
  }
  tr.group button {
    margin-inline-start: 12px;
  }
  tr.group span {
    margin-inline-start: 12px;
    font-weight: 400;
  }
  .import {
    max-width: 66ch;
  }
  .import > * + * {
    margin-top: 12px;
  }
  summary {
    cursor: pointer;
  }
  .choose fieldset {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 18px;
    margin: 8px 0 0;
    padding: 0;
    border: 0;
  }
  .choose button[aria-pressed='true'] {
    border-color: var(--act);
    background: var(--plate);
    font-weight: 600;
  }
  .choose button[aria-pressed='true']::before {
    content: '✓';
    margin-inline-end: 6px;
    color: var(--act);
  }
  .choose p {
    margin-top: 6px;
  }
  textarea {
    font-weight: 400;
    color: inherit;
    width: 100%;
    padding: 8px 10px;
    background: var(--well);
    border: 1px solid var(--pipe);
    border-radius: 3px;
    resize: vertical;
  }
</style>
