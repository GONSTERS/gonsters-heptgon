<script lang="ts">
  import { plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
  import { connectionHash, type Screen } from '../lib/route';

  /** The pages that the user may open. */
  let { screens }: { screens: Screen[] } = $props();

  const MOST = 20;

  let dialog: HTMLDialogElement;
  let input: HTMLInputElement;
  let query = $state('');
  let open = $state(false);
  let at = $state(0);

  type Hit = { name: string; kind: string; hash: string };
  const hits = $derived.by(() => {
    if (!open) return [];
    const needle = query.trim().toLowerCase();
    const out: Hit[] = [];
    /** Whether there is room for more. */
    const add = (name: string, kind: string, hash: string) => {
      if (name.toLowerCase().includes(needle)) out.push({ name, kind, hash });
      return out.length < MOST;
    };
    for (const s of screens) add(t(`nav_${s}`), t('search_kind_page'), `#${s}`);
    const connections = gateway.config?.connections ?? [];
    for (const c of connections) if (!add(c.id, t('search_kind_connection'), connectionHash(c.id))) return out;
    if (needle)
      for (const c of connections)
        for (const { path } of c.points)
          if (!add(`${c.asset}/${path}`, t('search_kind_point'), connectionHash(c.id, path))) return out;
    return out;
  });

  export function show() {
    query = '';
    at = 0;
    open = true;
    if (!dialog.open) dialog.showModal?.();
    input.focus();
  }

  function hide() {
    open = false;
    dialog.close?.();
  }

  function go(hit: Hit | undefined) {
    if (!hit) return;
    hide();
    location.hash = hit.hash;
  }

  function shortcut(event: KeyboardEvent) {
    if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'k') return;
    event.preventDefault();
    show();
  }

  function key(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === 'ArrowDown') at = Math.min(at + 1, hits.length - 1);
    else if (event.key === 'ArrowUp') at = Math.max(at - 1, 0);
    else if (event.key === 'Enter') go(hits[at]);
    else return;
    event.preventDefault();
    dialog.querySelector(`#hit-${at}`)?.scrollIntoView?.({ block: 'nearest' });
  }
</script>

<svelte:window onkeydown={shortcut} />

<dialog bind:this={dialog} aria-label={t('search_all')} onclose={() => (open = false)}>
  <input
    bind:this={input}
    role="combobox"
    aria-expanded="true"
    aria-controls="hits"
    aria-activedescendant={hits.length ? `hit-${at}` : undefined}
    aria-label={t('search_all')}
    autocomplete="off"
    spellcheck="false"
    maxlength="256"
    value={query}
    oninput={(e) => {
      query = e.currentTarget.value;
      at = 0;
    }}
    onkeydown={key}
  />
  <ul id="hits" role="listbox" aria-label={t('search_all')}>
    {#each hits as hit, i (i)}
      <!-- The keys are those of the field above. -->
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <li id="hit-{i}" role="option" aria-selected={i === at} onclick={() => go(hit)}>
        <bdi class="m">{plain(hit.name)}</bdi><span class="soft">{hit.kind}</span>
      </li>
    {/each}
  </ul>
  {#if open && !hits.length}<p role="status">{t('find_nothing')}</p>{/if}
  <button class="l" type="button" onclick={hide}>{t('close')}</button>
</dialog>

<style>
  dialog {
    width: min(560px, 92vw);
    max-height: 70vh;
    margin: 10vh auto auto;
    padding: 12px;
    color: inherit;
    background: var(--plate);
    border: 1px solid var(--pipe);
    border-radius: 8px;
  }
  dialog::backdrop {
    background: #0006;
  }
  ul {
    margin: 8px 0;
    padding: 0;
    list-style: none;
    max-height: 48vh;
    overflow-y: auto;
  }
  li {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 10px;
    border-radius: 4px;
    cursor: pointer;
  }
  li[aria-selected='true'] {
    background: var(--add);
  }
</style>
