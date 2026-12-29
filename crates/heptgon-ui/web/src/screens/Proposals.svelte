<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Diff, { MOST_ROWS } from '../components/Diff.svelte';
  import Mark from '../components/Mark.svelte';
  import { ApiError, get, post } from '../lib/api';
  import { diff, hunks } from '../lib/diff';
  import { loadMessage } from '../lib/draft.svelte';
  import { moment, plain } from '../lib/format';
  import { t, tables, type Key } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { summarise, type First, type Lists } from '../lib/proposals';
  import { session } from '../lib/session.svelte';
  import type { ConfigCheck, Proposal, ProposalDetail } from '../lib/types';

  /** As any apply: a reload can take minutes. */
  const APPLY_LIMIT = 300_000;
  const engineer = session.user?.role === 'engineer';

  type Chosen = {
    id: number;
    detail?: ProposalDetail;
    summary?: ReturnType<typeof summarise>;
    error?: ApiError;
  };

  let proposals = $state.raw<Proposal[]>();
  let loadError = $state.raw<ApiError>();
  let chosen = $state.raw<Chosen>();
  let failed = $state.raw<ApiError>();
  let done = $state<'applied' | 'rejected' | 'restart'>();
  let busy = $state<'applied' | 'rejected'>();
  let heading = $state<HTMLElement>();

  async function load() {
    loadError = undefined;
    try {
      proposals = (await get<{ proposals: Proposal[] }>('/api/proposals')).proposals;
    } catch (e) {
      loadError = e as ApiError;
    }
  }
  if (engineer) untrack(load);

  async function review(id: number) {
    const mine: Chosen = { id };
    chosen = mine;
    failed = done = undefined;
    let answer = mine;
    try {
      const detail = await get<ProposalDetail>(`/api/proposals/${id}`);
      answer = { id, detail };
      if (detail.before !== null && detail.after !== null) {
        // One after the other: the server works on few texts at a time.
        const before = await post<Lists>('/api/config/items', { text: detail.before });
        const after = await post<Lists>('/api/config/items', { text: detail.after });
        answer = { id, detail, summary: summarise(before, after) };
      }
    } catch (e) {
      answer = { ...answer, error: e as ApiError };
    }
    if (chosen !== mine) return;
    chosen = answer;
    await tick();
    heading?.focus();
  }

  function reload() {
    chosen = failed = done = undefined;
    load();
  }

  async function act(how: 'applied' | 'rejected', request: () => Promise<unknown>) {
    busy = how;
    failed = done = undefined;
    try {
      const answer = (await request()) as { restart_needed?: boolean } | undefined;
      done = answer?.restart_needed ? 'restart' : how;
      chosen = undefined;
    } catch (e) {
      failed = e as ApiError;
    }
    busy = undefined;
    await load();
  }

  function apply(d: ProposalDetail) {
    if (d.agent_gone && !confirm(t('prop_apply_gone', { warning: t(`prop_gone_${d.agent_gone}`) }))) return;
    act('applied', () => post(`/api/proposals/${d.id}/apply`, { base_sha256: d.sha256, ...(d.agent_gone && { agent_gone: d.agent_gone }) }, APPLY_LIMIT));
  }

  function reject(id: number) {
    if (!confirm(t('prop_reject_ask', { id: String(id) }))) return;
    act('rejected', () => post(`/api/proposals/${id}/reject`, {}));
  }

  function message(error: ApiError): string {
    const { code } = error;
    if (code === 'changed') return t('prop_outdated_long');
    if (code === 'agent_changed') return t('prop_agent_changed');
    if (code === 'closed' || code === 'no_proposal' || code === 'secret_rule') return t(`prop_${code}`);
    if (code === 'not_active') return t('prop_not_active');
    if (code === 'apply_busy') return t('prop_apply_busy');
    const body = error.body as { reason?: string; restored?: boolean } | undefined;
    const key = code === 'not_applied' && !body?.restored ? 'yaml_err_edited' : `yaml_err_${code}`;
    if (!Object.hasOwn(tables.en, key)) return loadMessage(error);
    return t(key as Key, { reason: plain(body?.reason ?? ''), list: '' });
  }

  function said(f: First): string {
    const about = { kind: t(`prop_${f.kind}`), id: plain(f.id) };
    if (f.what === 'removed') return t('prop_removed', about);
    if (f.what === 'point_addresses') {
      const changes = f.points.map((p) => `${plain(p.path)}: ${plain(p.from)} → ${plain(p.to)}`);
      return t('prop_point_addresses', { ...about, changes: changes.join(', ') });
    }
    if (f.what === 'points_removed') return t('prop_points_removed', { ...about, paths: f.paths.map(plain).join(', ') });
    const key = f.from === undefined ? 'prop_address_new' : f.to === undefined ? 'prop_address_gone' : 'prop_address';
    return t(key, { ...about, key: plain(f.key), from: plain(f.from ?? ''), to: plain(f.to ?? '') });
  }

  const problems = $derived((failed?.body as { check?: ConfigCheck } | undefined)?.check?.diagnostics ?? []);

  const rows = $derived.by(() => {
    const d = chosen?.detail;
    return d && d.before !== null && d.after !== null ? hunks(diff(d.before, d.after)) : [];
  });

  /** Lines that are not drawn must not be applied; what only removes entries, the summary says in full. */
  const undrawn = $derived.by(() => {
    if (rows.length <= MOST_ROWS) return false;
    const entries = chosen?.summary?.entries ?? [];
    const removal = entries.length > 0 && entries.every((e) => e.op === 'removed');
    return !removal || rows.some((r) => 'op' in r && r.op === '+');
  });
</script>

<div class="top">
  <div>
    <h1>{t('prop_title')}</h1>
    {#if engineer}<p class="soft">{t('prop_intro')}</p>{/if}
  </div>
  {#if engineer}<button class="b" type="button" disabled={!!busy} onclick={reload}>{t('prop_reload')}</button>{/if}
</div>

{#if done === 'restart'}<p role="status"><Mark state="warn" />{t('yaml_saved_restart')}</p>
{:else if done}<p role="status"><Mark state="ok" />{t(`prop_done_${done}`)}</p>{/if}
{#if busy === 'applied'}<p role="status">{t('yaml_applying')}</p>{/if}
{#if failed}
  <!-- Without an answer the change may have been made. -->
  <p class="f" role="alert">
    <Mark state="fault" />{failed.code === 'no_connection' ? t('prop_unsure') : message(failed)}
  </p>
  {#if problems.length}
    <ul>
      {#each problems as d, i (i)}<li><bdi class="raw">{plain(`${d.path}: ${d.message}`)}</bdi></li>{/each}
    </ul>
  {/if}
{/if}

{#if !engineer}
  <p>{t('prop_engineers')}</p>
{:else if loadError}
  <p class="f" role="alert"><Mark state="fault" />{message(loadError)}</p>
{:else if !proposals}
  <p>{t('prop_loading')}</p>
{:else if !proposals.length}
  <p>{t('prop_empty')}</p>
{:else}
  <table class="stack">
    <thead>
      <tr>
        <th>{t('prop_col')}</th><th>{t('prop_agent')}</th><th>{t('prop_reason')}</th><th>{t('prop_created')}</th>
        <th>{t('prop_state')}</th>
      </tr>
    </thead>
    <tbody>
      {#each proposals as p (p.id)}
        <tr>
          <td>
            <button class="b" type="button" disabled={!!busy} aria-current={chosen?.id === p.id ? 'true' : undefined} onclick={() => review(p.id)}
              >{t('prop_review', { id: String(p.id) })}</button
            >
          </td>
          <td class="m"><bdi class="raw">{plain(p.agent)}</bdi></td>
          <td><bdi class="raw">{plain(p.reason)}</bdi></td>
          <td><time datetime={p.created}>{moment(p.created, prefs.lang)}</time></td>
          <td>
            {t(`prop_${p.state}`)}
            {#if p.outdated}<div class="w"><Mark state="warn" />{t('prop_outdated')}</div>{/if}
            {#if p.state === 'open' && p.agent_gone}<div class="w"><Mark state="warn" />{t(`prop_gone_${p.agent_gone}`)}</div>{/if}
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
{/if}

{#if chosen && (chosen.detail || chosen.error)}
  {const d = $derived(chosen.detail)}
  <section>
    <h2 tabindex="-1" bind:this={heading}>{t('prop_heading', { id: String(chosen.id) })}</h2>
    {#if chosen.error}
      <p class="f" role="alert"><Mark state="fault" />{message(chosen.error)}</p>
    {/if}
    {#if d}
      <dl>
        <dt>{t('prop_agent')}</dt>
        <dd class="m"><bdi class="raw">{plain(d.agent)}</bdi></dd>
        <dt>{t('prop_reason')}</dt>
        <dd><bdi class="raw">{plain(d.reason)}</bdi></dd>
      </dl>
      {#if d.state !== 'open'}
        <p>{t(`prop_${d.state}`)}</p>
      {:else}
        {#if d.agent_gone}<p class="w"><Mark state="warn" />{t(`prop_gone_${d.agent_gone}`)}</p>{/if}
        {#if d.outdated}<p class="w"><Mark state="warn" />{t('prop_outdated_long')}</p>{/if}
        {#if d.problem}
          <p class="f">
            <Mark state="fault" />{d.problem === 'secret_rule' ? t('prop_secret_rule') : t('prop_problem', { code: d.problem })}
          </p>
        {/if}
        {#if chosen.summary}
          {const { first, entries } = $derived(chosen.summary)}
          <div class="first">
            <h3>{t('prop_first')}</h3>
            {#if first.length}
              <ul>
                {#each first as f, i (i)}<li><Mark state="warn" /><bdi class="raw">{said(f)}</bdi></li>{/each}
              </ul>
            {:else}
              <p>{t('prop_none_first')}</p>
            {/if}
          </div>
          <h3>{t('prop_entries')}</h3>
          <ul>
            {#each entries as e (`${e.kind} ${e.id}`)}
              <li>
                <bdi class="raw"
                  >{t(`prop_entry_${e.op}`, { kind: t(`prop_${e.kind}`), id: plain(e.id), keys: e.keys.map(plain).join(', ') })}</bdi
                >
              </li>
            {/each}
          </ul>
        {/if}
        {#if d.before !== null && d.after !== null}
          <h3 id="proposed">{t('prop_text')}</h3>
          <p>{t('prop_sides')}</p>
          <Diff {rows} wrap labelledby="proposed" added={t('prop_in_after')} removed={t('prop_in_before')} />
        {/if}
        {#if undrawn}<p class="w"><Mark state="warn" />{t('prop_too_long')}</p>{/if}
        <div class="acts">
          <button
            class="b p"
            type="button"
            disabled={!!busy || d.outdated || !!d.problem || !chosen.summary || undrawn}
            onclick={() => apply(d)}>{t('prop_apply')}</button
          >
          <button class="b" type="button" disabled={!!busy} onclick={() => reject(d.id)}>{t('prop_reject')}</button>
        </div>
      {/if}
    {/if}
  </section>
{/if}

<style>
  section {
    display: grid;
    gap: 10px;
    margin-top: 28px;
  }
  dt {
    font-weight: 600;
  }
  dd {
    margin: 0 0 8px;
  }
  ul {
    margin: 0;
  }
  dd,
  li {
    overflow-wrap: anywhere;
  }
  /* In the order the letters are written in, so that nothing reads as something else. */
  .raw {
    unicode-bidi: isolate-override;
    direction: ltr;
  }
  .first {
    border: 2px solid var(--warn);
    border-radius: 4px;
    padding: 12px 16px;
  }
  button[aria-current] {
    border-width: 4px;
    text-decoration: underline;
    text-underline-offset: 3px;
  }
</style>
