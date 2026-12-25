<!-- Keeps a new password on the gateway and gives the field its reference (FR-U06). -->
<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { ApiError, get, put } from '../lib/api';
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import Mark from './Mark.svelte';

  let { field, onsaved }: { field: string; onsaved: (reference: string) => void } = $props();

  type Store = { dir: string; names: string[] };
  const uid = $props.id();
  let open = $state(false);
  let store = $state.raw<Store>();
  let name = $state('');
  let busy = $state(false);
  let failed = $state.raw<() => string>();
  let saved = $state.raw<string>();
  let opener = $state<HTMLButtonElement>();
  let nameBox = $state<HTMLInputElement>();
  // The value stays in its input only: never in state, so nothing can keep or show it.
  let password = $state<HTMLInputElement>();
  let gone = false;
  onDestroy(() => (gone = true));

  function words(e: unknown): string {
    const { status, code } = e as ApiError;
    if (code === 'no_connection') return t('no_connection');
    if (status === 409) return t('secret_err_full');
    if (status === 400 || status === 413) return t('secret_err_value');
    // Nothing else of the answer: it must not be able to echo the value.
    return t('secret_err_failed', { code: plain(code) });
  }

  async function show() {
    open = true;
    failed = saved = undefined;
    await tick();
    nameBox?.focus();
    try {
      store = await get<Store>('/api/secrets');
    } catch (e) {
      const { code } = e as ApiError;
      failed = () => (code === 'no_connection' ? t('no_connection') : t('secret_err_list', { code: plain(code) }));
    }
  }

  async function close() {
    open = false;
    name = '';
    failed = undefined;
    await tick();
    opener?.focus();
  }

  async function save() {
    if (busy) return;
    const value = password!.value;
    password!.value = '';
    failed = undefined;
    if (!/^[a-z0-9_-]{1,64}$/.test(name)) return void (failed = () => t('secret_err_name'));
    if (!value) return void (failed = () => t('secret_err_empty'));
    const as = name;
    busy = true;
    try {
      // Asked anew: another user can have taken the name since the panel was opened.
      store = await get<Store>('/api/secrets');
      if (gone || (store.names.includes(as) && !confirm(t('secret_replace', { name: as })))) return;
      await put(`/api/secrets/${as}`, { value });
      if (gone) return;
      onsaved(`\${file:${store.dir}/${as}}`);
      saved = as;
      await close();
    } catch (e) {
      failed = () => words(e);
    } finally {
      busy = false;
    }
  }

  function keys(event: KeyboardEvent) {
    // Enter saves the password, not the form around it.
    if (event.key !== 'Enter') return;
    event.preventDefault();
    save();
  }
</script>

{#if !open}
  <div class="acts">
    <button class="l" type="button" bind:this={opener} onclick={show}
      >{t('secret_open', { name: field })}</button
    >
  </div>
{:else}
  <!-- What is typed here is not of the form around it. -->
  <div
    class="panel"
    role="group"
    aria-label={t('secret_open', { name: field })}
    oninput={(e) => e.stopPropagation()}
    onchange={(e) => e.stopPropagation()}
  >
    <label for={`${uid}-name`}>{t('secret_name')}</label>
    <input
      id={`${uid}-name`}
      data-secret-name
      list={`${uid}-names`}
      autocomplete="off"
      spellcheck="false"
      aria-describedby={`${uid}-help`}
      bind:this={nameBox}
      bind:value={name}
      onkeydown={keys}
    />
    <datalist id={`${uid}-names`}>
      {#each store?.names ?? [] as n (n)}<option value={n}></option>{/each}
    </datalist>
    <p id={`${uid}-help`} class="soft">{t('secret_name_help')}</p>
    {#if store}
      <p class="soft">
        {store.names.length
          ? t('secret_names', { list: store.names.map(plain).join(', ') })
          : t('secret_none')}
      </p>
    {/if}
    <label for={`${uid}-value`}>{t('secret_value')}</label>
    <input
      id={`${uid}-value`}
      type="password"
      data-new-secret
      autocomplete="new-password"
      bind:this={password}
      onkeydown={keys}
    />
    <p class="soft">{t('secret_note')}</p>
    <div class="acts">
      <button class="b" type="button" aria-disabled={busy} onclick={save}>{t('secret_save')}</button>
      <button class="b" type="button" aria-disabled={busy} onclick={() => busy || close()}>{t('secret_cancel')}</button>
    </div>
    {#if failed}<p class="f" role="alert"><Mark state="fault" />{failed()}</p>{/if}
  </div>
{/if}
<!-- Always there: a screen reader says only what appears in a region that it already knows. -->
<p role="status">
  {busy ? t('secret_saving') : saved ? `${t('secret_saved', { name: saved })} ${t('secret_note')}` : ''}
</p>

<style>
  .panel {
    display: grid;
    gap: 6px;
  }
  p {
    font-weight: 400;
  }
  p.f {
    font-weight: 600;
  }
  p:empty {
    margin: 0;
  }
</style>
