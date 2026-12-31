<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { ApiError, post } from '../lib/api';
  import { formMessage } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { object } from '../lib/keep';
  import Mark from './Mark.svelte';

  type Values = Record<string, unknown>;
  let {
    point,
    name,
    onchange,
    onclose,
  }: {
    point: Values;
    /** As the gateway names the point. */
    name: string;
    onchange: (point: Values) => void;
    onclose: () => void;
  } = $props();

  interface Input {
    name: string;
    point: string;
    sample: string;
  }
  const start = untrack(() => (object(point.script) ? point.script : {}));
  let rows = $state<Input[]>(
    Object.entries(object(start.inputs) ? start.inputs : {}).map(([name, of]) => ({
      name,
      point: String(of),
      sample: '1',
    })),
  );
  if (!rows.length) rows.push({ name: '', point: '', sample: '1' });
  let code = $state(String(start.code ?? ''));
  let dt = $state('1');
  let runs = $state('5');

  const inputs = () => Object.fromEntries(rows.filter((r) => r.name || r.point).map((r) => [r.name, r.point]));

  function save() {
    said = undefined;
    const next = { ...point };
    const named = inputs();
    if (!code && !Object.keys(named).length) delete next.script;
    else {
      next.script = { inputs: named, code };
      // A computed point has no address: the form of a new point starts with an empty one.
      if (next.address === '') delete next.address;
    }
    onchange(next);
  }

  function remove() {
    const next = { ...point };
    delete next.script;
    onchange(next);
    onclose();
  }

  let busy = $state(false);
  let said = $state.raw<{ text: () => string; fault: boolean }>();
  let gone = false;
  onDestroy(() => (gone = true));

  async function tryIt() {
    if (busy) return;
    busy = true;
    said = undefined;
    try {
      const answer = await post<{ values: number[] }>('/api/config/script', {
        code,
        inputs: Object.fromEntries(rows.filter((r) => r.name).map((r) => [r.name, Number(r.sample) || 0])),
        dt: Number(dt) || 0,
        runs: Number(runs) || 1,
      });
      if (gone) return;
      const values = answer.values.join(', ');
      said = { text: () => t('script_result', { values }), fault: false };
    } catch (e) {
      const { code, body } = e as ApiError;
      const message = plain((body as { message?: string } | undefined)?.message ?? '');
      said = { text: () => (code === 'script' ? message : formMessage(code)), fault: true };
    } finally {
      busy = false;
    }
  }
</script>

<fieldset class="script">
  <legend>{t('script_title', { name })}</legend>
  <p class="soft">{t('script_help')}</p>
  {#each rows as row, i (i)}
    <div class="row">
      <input
        class="m"
        aria-label={t('script_input_name', { n: String(i + 1) })}
        autocomplete="off"
        spellcheck="false"
        bind:value={row.name}
        oninput={save}
      />
      <span aria-hidden="true">=</span>
      <input
        class="m wide"
        aria-label={t('script_input_point', { n: String(i + 1) })}
        autocomplete="off"
        spellcheck="false"
        bind:value={row.point}
        oninput={save}
      />
      <input
        class="m"
        aria-label={t('script_sample', { n: String(i + 1) })}
        inputmode="decimal"
        autocomplete="off"
        bind:value={row.sample}
      />
    </div>
  {/each}
  <button type="button" class="l" onclick={() => rows.push({ name: '', point: '', sample: '1' })}>
    {t('script_input_add')}
  </button>
  <div class="field">
    <label for="script-code">{t('script_code')}</label>
    <textarea id="script-code" class="m" rows="10" wrap="off" spellcheck="false" bind:value={code} oninput={save}
    ></textarea>
  </div>
  <div class="row">
    <label for="script-dt">{t('script_dt')}</label>
    <input id="script-dt" class="m" inputmode="decimal" autocomplete="off" bind:value={dt} />
    <label for="script-runs">{t('script_runs')}</label>
    <input id="script-runs" class="m" inputmode="numeric" autocomplete="off" bind:value={runs} />
  </div>
  <div class="row">
    <button type="button" class="b" aria-disabled={busy} onclick={tryIt}>{t('script_test')}</button>
    <button type="button" class="b" onclick={remove}>{t('script_remove')}</button>
    <button type="button" class="b" onclick={onclose}>{t('script_close')}</button>
  </div>
  {#if said?.fault}
    <p class="f" role="alert"><Mark state="fault" />{said.text()}</p>
  {/if}
  <p role="status" class="m">{said && !said.fault ? said.text() : ''}</p>
</fieldset>

<style>
  .script {
    max-width: 80ch;
    padding: 12px;
    border: 1px solid var(--pipe);
    border-radius: 3px;
  }
  .script > * + * {
    margin-top: 10px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .row input {
    width: 7em;
  }
  .row input.wide {
    width: 18em;
  }
  textarea {
    width: 100%;
    padding: 8px 10px;
    color: inherit;
    background: var(--well);
    border: 1px solid var(--pipe);
    border-radius: 3px;
    resize: vertical;
  }
</style>
