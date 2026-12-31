<script lang="ts">
  import { t } from '../lib/i18n';
  import { exactly, readValue, type Field } from '../lib/schema';
  import SecretField from './SecretField.svelte';
  import Self from './SchemaFields.svelte';

  type Values = Record<string, unknown>;
  /** A key that `fields` does not name stays in `value` as it was. */
  let {
    fields,
    value,
    onchange,
    errors = {},
  }: {
    fields: Field[];
    value: Values;
    onchange: (value: Values) => void;
    /** What the gateway said about a field, by key. */
    errors?: Record<string, string>;
  } = $props();

  const uid = $props.id();
  /** Per map: the name typed for a new entry, and whether it was refused. */
  let names = $state<Record<string, string>>({});
  let taken = $state<Record<string, boolean>>({});

  /** Fields that the user wrote into; other text is as the file has it. */
  let written = $state<Record<string, boolean>>({});

  /** A number as YAML can write it: `5.0`, `1_000`, `007`, `0x10`. */
  const NUMERIC =
    /^\s*[+-]?((\d[\d_]*(\.[\d_]*)?|\.\d[\d_]*)([eE][+-]?\d+)?|0x[\da-fA-F_]+|0o[0-7_]+|0b[01_]+)\s*$/;

  const block = (v: unknown): Values =>
    typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Values) : {};

  /** `undefined` removes the key. */
  function set(key: string, next: unknown) {
    const out: Values = { ...value, [key]: next };
    if (next === undefined) delete out[key];
    onchange(out);
  }
  const setBlock = (key: string, next: Values) =>
    set(key, Object.keys(next).length ? next : undefined);

  const shown = (v: unknown) => (Array.isArray(v) ? v.join('\n') : String(v ?? ''));
  /** A one-line control would drop the line breaks. */
  const long = (v: unknown) => shown(v).includes('\n');

  // A password is masked. A reference is not one: clear once complete, or while it is begun.
  const clear = (text: string) => text === '' || text === '$' || /^\$\{[^}]*\}$/.test(text);
  const begun = (text: string) => clear(text) || (text.startsWith('${') && !text.includes('}'));

  function problem(f: Field, v: unknown): string {
    if (v === undefined || v === null) return f.required ? t('field_required') : '';
    if (f.kind !== 'number') return '';
    let n = v as number;
    if (typeof v !== 'number') {
      if (!NUMERIC.test(String(v))) return t('field_number');
      n = Number(String(v).replaceAll('_', '').trim());
      // Beyond what the browser holds exactly: fine as the file has it, not as typed here.
      if (!exactly(f, n)) return written[f.key] ? t('field_too_large') : '';
    }
    if (f.integer && !Number.isInteger(n)) return t('field_integer');
    const { min, max } = f;
    if ((min === undefined || n >= min) && (max === undefined || n <= max)) return '';
    return max === undefined
      ? t('field_min', { min: String(min) })
      : t('field_range', { min: String(min), max: String(max) });
  }

  const label = (f: Field, choice: string) =>
    f.kind === 'bool' && (choice === 'true' || choice === 'false')
      ? t(choice === 'true' ? 'field_yes' : 'field_no')
      : choice;

  const choices = (f: Field, v: unknown) => {
    const list = f.kind === 'bool' ? ['true', 'false'] : f.choices!;
    // A value that is not offered is not lost.
    return v === undefined || v === null || list.includes(String(v)) ? list : [...list, String(v)];
  };

  function add(key: string) {
    const name = names[key] ?? '';
    if (!name) return;
    const map = block(value[key]);
    taken[key] = Object.hasOwn(map, name);
    if (taken[key]) return;
    names[key] = '';
    set(key, { ...map, [name]: '' });
  }
  function remove(key: string, name: string) {
    const map = { ...block(value[key]) };
    delete map[name];
    setBlock(key, map);
    // The button is gone with its entry.
    document.getElementById(`${uid}-${key}-new`)?.focus();
  }
</script>

{#snippet help(id: string, text: string)}
  <!-- The descriptions of the schema are English. -->
  {#if text}<p {id} class="soft" lang="en">{text}</p>{/if}
{/snippet}

<div class="fields">
  {#each fields as f (f.key)}
    {const id = $derived(`${uid}-${f.key}`)}
    {#if f.kind === 'object'}
      <fieldset aria-describedby={f.help ? `${id}-help` : undefined}>
        <legend class="m">{f.key}</legend>
        {@render help(`${id}-help`, f.help)}
        {#if f.fields}
          <Self fields={f.fields} value={block(value[f.key])} onchange={(v) => setBlock(f.key, v)} />
        {:else}
          {#each Object.entries(block(value[f.key])) as [name, entry], i (name)}
            <div class="entry">
              <label class="m" for={`${id}-${i}`}>{name}</label>
              <svelte:element
                this={long(entry) && !f.secret ? 'textarea' : 'input'}
                id={`${id}-${i}`}
                type={f.secret && !clear(shown(entry)) ? 'password' : 'text'}
                autocomplete={f.secret ? 'new-password' : 'off'}
                spellcheck="false"
                rows={long(entry) && !f.secret ? 3 : undefined}
                value={shown(entry)}
                oninput={(e: Event & { currentTarget: HTMLInputElement }) => {
                  if (f.secret) e.currentTarget.type = begun(e.currentTarget.value) ? 'text' : 'password';
                }}
                onchange={(e: Event & { currentTarget: HTMLInputElement }) =>
                  set(f.key, { ...block(value[f.key]), [name]: e.currentTarget.value })}
              />
              <button type="button" class="l" onclick={() => remove(f.key, name)}>
                {t('field_remove', { name })}
              </button>
              {#if f.secret}
                <SecretField field={name} onsaved={(ref) => set(f.key, { ...block(value[f.key]), [name]: ref })} />
              {/if}
            </div>
          {/each}
          <div class="entry">
            <label for={`${id}-new`}>{t('field_new_name')}</label>
            <input
              id={`${id}-new`}
              data-new-name
              autocomplete="off"
              spellcheck="false"
              aria-invalid={taken[f.key] || undefined}
              aria-describedby={taken[f.key] ? `${id}-taken` : undefined}
              bind:value={names[f.key]}
              oninput={() => (taken[f.key] = false)}
              onkeydown={(e) => {
                if (e.key !== 'Enter') return;
                e.preventDefault();
                add(f.key);
              }}
            />
            <button type="button" class="b" onclick={() => add(f.key)}>{t('field_add')}</button>
          </div>
          {#if taken[f.key]}<p id={`${id}-taken`} class="f" role="alert">{t('field_taken')}</p>{/if}
        {/if}
      </fieldset>
    {:else if !f.fields}
      <!-- A list of blocks (the points) has its own table. -->
      {const v = $derived(value[f.key])}
      {const error = $derived(problem(f, v) || (errors[f.key] ?? ''))}
      {const described = $derived([f.help && `${id}-help`, error && `${id}-error`].filter(Boolean).join(' '))}
      <div class="field">
        <label class="m" for={id}>{f.label ?? f.key}</label>
        {#if f.kind === 'bool' || f.kind === 'choice'}
          <select
            {id}
            required={f.required}
            aria-invalid={error ? true : undefined}
            aria-describedby={described || undefined}
            value={shown(v)}
            onchange={(e) => set(f.key, readValue(f, e.currentTarget.value))}
          >
            <option value="">–</option>
            {#each choices(f, v) as choice (choice)}
              <option value={choice}>
                {label(f, choice)}
              </option>
            {/each}
          </select>
        {:else if f.kind === 'list' || (f.kind === 'text' && !f.secret && long(v))}
          <textarea
            {id}
            rows="3"
            spellcheck="false"
            required={f.required}
            aria-invalid={error ? true : undefined}
            aria-describedby={described || undefined}
            value={shown(v)}
            onchange={(e) => set(f.key, readValue(f, e.currentTarget.value))}
          ></textarea>
        {:else}
          <input
            {id}
            type={f.secret && !clear(shown(v)) ? 'password' : 'text'}
            autocomplete={f.secret ? 'new-password' : 'off'}
            spellcheck="false"
            inputmode={f.kind === 'number' ? (f.integer ? 'numeric' : 'decimal') : undefined}
            required={f.required}
            aria-invalid={error ? true : undefined}
            aria-describedby={described || undefined}
            value={shown(v)}
            oninput={(e) => {
              if (f.secret) e.currentTarget.type = begun(e.currentTarget.value) ? 'text' : 'password';
            }}
            onchange={(e) => {
              if (f.secret) e.currentTarget.type = clear(e.currentTarget.value) ? 'text' : 'password';
              written[f.key] = true;
              set(f.key, readValue(f, e.currentTarget.value));
            }}
          />
        {/if}
        {@render help(`${id}-help`, f.help)}
        <!-- There before the error is, so that a screen reader says one that appears. -->
        <p id={`${id}-error`} class="f" aria-live="polite">{error}</p>
        {#if f.secret}<SecretField field={f.key} onsaved={(ref) => set(f.key, ref)} />{/if}
      </div>
    {/if}
  {/each}
</div>

<style>
  .fields {
    display: grid;
    gap: 18px;
    max-width: 66ch;
  }
  .field p {
    font-weight: 400;
  }
  .field p.f {
    font-weight: 600;
  }
  /* Out of the grid, so that it takes no gap. */
  .field p.f:empty {
    position: absolute;
  }
  fieldset {
    display: grid;
    gap: 12px;
    margin: 0;
    padding: 12px 16px 16px;
    border: 1px solid var(--rule);
    border-radius: 4px;
  }
  legend {
    padding: 0 6px;
    font-weight: 600;
  }
  .entry {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
  }
  .entry input {
    flex: 1 1 12em;
    width: auto;
  }
  textarea {
    font: inherit;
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
