<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Diff from '../components/Diff.svelte';
  import Mark from '../components/Mark.svelte';
  import { ApiError, get } from '../lib/api';
  import { diff, hunks } from '../lib/diff';
  import { draftOf, keeps, loadMessage, useVersion, type Draft } from '../lib/draft.svelte';
  import { moment, plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { session } from '../lib/session.svelte';
  import type { ConfigFile, Version } from '../lib/types';

  /** Longer than the server takes to compare the file with what runs. */
  const LOAD_LIMIT = 30_000;
  // Both are fixed for this screen: another user gets a new one.
  const engineer = session.user?.role === 'engineer';
  const user = session.user?.user ?? '';
  const d: Draft = draftOf(user);

  let versions = $state.raw<Version[]>();
  /** The text of the file now, `null` if it cannot be read. */
  let file = $state.raw<string | null>(null);
  let loadError = $state.raw<ApiError>();
  let chosen = $state.raw<{ id: number; text?: string; error?: ApiError }>();
  let heading = $state<HTMLElement>();
  let asked = 0;

  async function load() {
    const mine = ++asked;
    loadError = undefined;
    try {
      const [list, now] = await Promise.all([
        get<{ versions: Version[] }>('/api/config/versions'),
        get<ConfigFile>('/api/config/file', LOAD_LIMIT),
      ]);
      if (mine !== asked) return;
      versions = list.versions;
      file = now.text;
    } catch (e) {
      if (mine === asked) loadError = e as ApiError;
    }
  }

  // Also when an apply ends: it changes the file and the versions.
  $effect(() => {
    void d.round;
    if (engineer) untrack(load);
  });

  /** The service writes two notes itself, in English; the other cell already says "found on disk". */
  function note({ user: by, note }: Version): string {
    if (!by) return '';
    if (note === 'restored after a failed reload') return t('changes_restored');
    const [, id, agent] = /^proposal (\d+) by agent ([a-z0-9_-]+)$/.exec(note) ?? [];
    return id && agent ? t('changes_proposal', { id, agent }) : plain(note);
  }

  /** By hand: also leaves what was chosen, which may be gone. */
  function reload() {
    chosen = undefined;
    load();
  }

  async function compare(id: number) {
    const mine = { id };
    chosen = mine;
    let answer: typeof chosen;
    try {
      answer = { id, text: (await get<{ text: string }>(`/api/config/versions/${id}`)).text };
    } catch (e) {
      answer = { id, error: e as ApiError };
    }
    // Another one was chosen meanwhile, or the list was loaded again.
    if (chosen !== mine) return;
    chosen = answer;
    // The diff is below the list.
    await tick();
    heading?.focus();
  }

  const rows = $derived(
    chosen?.text !== undefined && file !== null && chosen.text !== file
      ? hunks(diff(file, chosen.text))
      : [],
  );

  /** Only opens a draft. The config page checks and applies it like any other. */
  function use(text: string) {
    // The draft that is open now would take the place of the kept copy.
    if (keeps(d) && d.kept !== null && !confirm(t('yaml_replace_kept'))) return;
    if (useVersion(user, text)) location.hash = '#yaml';
  }
</script>

<div class="top">
  <div>
    <h1>{t('changes_title')}</h1>
    {#if engineer}<p class="soft">{t('changes_intro')}</p>{/if}
  </div>
  {#if engineer}
    <button class="b" type="button" onclick={reload}>{t('changes_reload')}</button>
  {/if}
</div>

{#if !engineer}
  <p>{t('changes_engineers')}</p>
{:else if loadError}
  <p class="f" role="alert">
    <!-- That message of the config page names its own button. -->
    <Mark state="fault" />{loadError.code === 'not_active' ? t('changes_not_active') : loadMessage(loadError)}
  </p>
{:else if !versions}
  <p>{t('changes_loading')}</p>
{:else if !versions.length}
  <p>{t('changes_empty')}</p>
{:else}
  <table class="stack">
    <thead>
      <tr>
        <th>{t('changes_col')}</th><th>{t('changes_when')}</th><th>{t('changes_by')}</th><th>{t('changes_note')}</th>
        <th><span class="unseen">{t('changes_compare_col')}</span></th>
      </tr>
    </thead>
    <tbody>
      {#each versions as v (v.id)}
        {const when = $derived(new Date(v.ts * 1000).toISOString())}
        <tr>
          <td>{t('changes_version', { id: String(v.id) })}</td>
          <td>
            <time datetime={when}>{moment(when, prefs.lang)}</time>
            {#if v.current}<div><Mark state="ok" />{t('changes_current')}</div>{/if}
          </td>
          <td>{#if v.user}<bdi>{plain(v.user)}</bdi>{:else}<span class="soft">{t('changes_disk')}</span>{/if}</td>
          <td><bdi>{note(v)}</bdi></td>
          <td>
            <button class="b" type="button" aria-current={chosen?.id === v.id ? 'true' : undefined} onclick={() => compare(v.id)}
              >{t('changes_compare', { id: String(v.id) })}</button
            >
          </td>
        </tr>
      {/each}
    </tbody>
  </table>

  {#if chosen && (chosen.text !== undefined || chosen.error)}
    {const id = $derived(String(chosen.id))}
    <section>
      <h2 id="compared" tabindex="-1" bind:this={heading}>{t('changes_heading', { id })}</h2>
      {#if chosen.error}
        <p class="f" role="alert">
          <Mark state="fault" />{chosen.error.code === 'not_found' ? t('changes_gone') : loadMessage(chosen.error)}
        </p>
      {:else}
        {#if file === null}
          <p class="w"><Mark state="warn" />{t('changes_no_file')}</p>
        {:else if chosen.text === file}
          <p>{t('changes_same')}</p>
        {:else}
          <p>{t('changes_sides', { id })}</p>
          <Diff
            {rows}
            labelledby="compared"
            added={t('changes_in_version', { id })}
            removed={t('changes_in_file')}
          />
        {/if}
        {#if d.busy === 'apply'}<p role="status">{t('yaml_applying')}</p>{/if}
        <button class="b p" type="button" disabled={d.busy === 'apply'} onclick={() => use(chosen!.text!)}
          >{t('changes_use')}</button
        >
      {/if}
    </section>
  {/if}
{/if}

<style>
  /* Which one is compared, also without colour. */
  button[aria-current] {
    border-width: 4px;
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  section {
    display: grid;
    gap: 10px;
    justify-items: start;
    margin-top: 28px;
  }
  section :global(.diff) {
    justify-self: stretch;
  }
</style>
