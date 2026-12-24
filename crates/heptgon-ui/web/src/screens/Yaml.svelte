<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import { ApiError, get } from '../lib/api';
  import { diff, hunks } from '../lib/diff';
  import {
    applyDraft,
    checkDraft,
    discardDraft,
    draftOf,
    follow,
    isDirty,
    takeFile,
    UNTOUCHED,
    type Draft,
  } from '../lib/draft.svelte';
  import { shown, typed } from '../lib/eol';
  import { count, t, type Key } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { session } from '../lib/session.svelte';
  import type { ConfigCheck, ConfigFile, Diagnostic } from '../lib/types';

  /** Longer than the server takes to compare the file with what runs. */
  const LOAD_LIMIT = 30_000;
  const MAX_NOTE = 500;
  /** Lines of the diff that are drawn. */
  const MOST_ROWS = 2000;
  const REASONS = {
    not_managed: 'yaml_not_managed',
    missing: 'yaml_missing',
    not_regular: 'yaml_not_regular',
    not_utf8: 'yaml_not_utf8',
    too_large: 'yaml_big',
    io: 'yaml_io',
  } as const;
  // Both are fixed for this screen: another user gets a new one.
  const engineer = session.user?.role === 'engineer';
  const d: Draft = draftOf(session.user?.user ?? '');

  let file = $state.raw<ConfigFile>();
  let loadError = $state.raw<ApiError>();
  let area = $state<HTMLTextAreaElement>();
  let gutter = $state<HTMLElement>();
  let status = $state<HTMLElement>();
  let asked = 0;

  async function load() {
    const mine = ++asked;
    loadError = undefined;
    try {
      const answer = await get<ConfigFile>('/api/config/file', LOAD_LIMIT);
      if (mine !== asked) return;
      file = answer;
      // While an apply runs the file is the new one and the base still the old.
      if (answer.text !== null && d.busy !== 'apply') {
        follow(d, { text: answer.text, sha256: answer.sha256! });
      }
    } catch (e) {
      if (mine === asked) loadError = e as ApiError;
    }
  }

  $effect(() => {
    void d.round;
    if (engineer) untrack(load);
  });

  const text = $derived(d.text === null ? null : shown(d.text));
  const numbers = $derived(
    // Two more for the room that a scroll bar takes.
    text === null ? '' : Array.from({ length: text.split('\n').length }, (_, i) => i + 1).join('\n') + '\n\n',
  );
  const current = $derived(
    d.checked && d.checked.text === d.text && d.checked.sha256 === d.base?.sha256
      ? d.checked.result
      : null,
  );
  const valid = $derived(!!current && !current.diagnostics.length && current.refused === null);
  const dirty = $derived(isDirty(d));
  const differs = $derived(file?.running.state === 'differs');
  const noteLong = $derived(new TextEncoder().encode(d.note).length > MAX_NOTE);
  const changes = $derived(
    current ? current.added.length + current.removed.length + current.restarted.length : 0,
  );
  const rows = $derived(valid && dirty && d.base && d.text !== null ? hunks(diff(d.base.text, d.text)) : []);

  function name(part: string): string {
    const [, kind, id] = /^(connection|sink):(.*)$/.exec(part) ?? [];
    return kind ? t(`yaml_${kind as 'connection' | 'sink'}`, { id: id! }) : part;
  }
  const list = (parts: string[]) => parts.map(name).join(', ');

  function input() {
    d.text = typed(d.text!, area!.value, d.base?.text ?? d.text!);
    d.done = null;
    d.problem = null;
  }

  // These buttons go away with what they do, and the focus must not go with them.
  async function openNew() {
    // The copy from the last time would go.
    if (d.kept !== null && !confirm(t('yaml_replace_kept'))) return;
    takeFile(d, { text: file!.text!, sha256: file!.sha256! });
    await tick();
    area?.focus();
  }

  async function discard() {
    if (!confirm(t('yaml_discard_ask'))) return;
    discardDraft(d);
    await tick();
    area?.focus();
  }

  function removeCopy() {
    d.kept = null;
    area?.focus();
  }

  async function apply() {
    await applyDraft(d);
    await tick();
    const at = document.activeElement;
    if (!at?.isConnected || at === document.body || at.matches(':disabled')) status?.focus();
  }

  /** Selects the line, so that it is seen also without colour. */
  function jump(line: number) {
    if (!area) return;
    const lines = area.value.split('\n');
    const at = Math.min(Math.max(line, 1), lines.length) - 1;
    const start = lines.slice(0, at).reduce((sum, l) => sum + l.length + 1, 0);
    area.focus();
    area.setSelectionRange(start, start + lines[at]!.length);
    const height = parseFloat(getComputedStyle(area).lineHeight) || 22;
    area.scrollTop = Math.max(0, (at - 3) * height);
  }

  /** A changed line with what the eye cannot see of it. */
  function visible(line: string, op: string): string {
    const body = line.replace(/[\r\n]+$/, '');
    if (op === ' ') return body;
    const end = line.endsWith('\r\n') ? '␍' : /[\r\n]$/.test(line) ? '' : ' ∅';
    return body.replace(/\t/g, '→\t') + end;
  }

  type Body = {
    reason?: string;
    references?: string[];
    diagnostics?: Diagnostic[];
    restored?: boolean;
    reloaded?: boolean;
    restart_needed?: boolean;
  };

  /** Why a request did not work, and what is then certain. */
  function explain({ action, error }: NonNullable<Draft['problem']>): string[] {
    const body = (error.body ?? {}) as Body;
    const { code } = error;
    const known: Record<string, () => string[]> = {
      reload_failed: () => [
        t('yaml_not_applied'),
        t('yaml_err_reload_failed', { reason: body.reason ?? '' }),
        t(body.reloaded ? 'yaml_runs_old' : 'yaml_unconfirmed'),
        ...(body.restart_needed ? [t('yaml_restart_needed')] : []),
      ],
      restore_failed: () => [
        t('yaml_not_applied'),
        t('yaml_err_restore_failed', { reason: body.reason ?? '' }),
        ...(body.restart_needed ? [t('yaml_restart_needed')] : []),
      ],
      not_applied: () => [
        t('yaml_not_applied'),
        t(body.restored ? 'yaml_err_not_applied' : 'yaml_err_edited'),
      ],
    };
    if (known[code]) return known[code]();
    if (code === 'file_unreadable') {
      const reason = REASONS[body.reason as keyof typeof REASONS] ?? 'yaml_io';
      return [t('yaml_nothing_changed'), t(reason)];
    }
    if (code === 'not_managed') return [t('yaml_nothing_changed'), t('yaml_not_managed')];
    const key = `yaml_err_${code}`;
    const why =
      code === 'no_connection'
        ? t('no_connection')
        : UNTOUCHED.has(code)
          ? t(key as Key, { list: (body.references ?? []).join(', ') })
          : t('yaml_err_other', { code });
    // A check writes nothing.
    const certain = action === 'check' || UNTOUCHED.has(code);
    return [t(certain ? 'yaml_nothing_changed' : 'yaml_not_known'), why];
  }

  function loadMessage(error: ApiError): string {
    if (error.code === 'no_connection') return t('no_connection');
    if (error.code === 'forbidden') return t('yaml_err_forbidden');
    if (error.code === 'tls_required') return t('yaml_err_tls_required');
    if (error.code === 'not_active') return t('yaml_err_not_active');
    return t('yaml_err_other', { code: error.code });
  }
</script>

{#snippet diagnostics(found: Diagnostic[], link: boolean)}
  <ul>
    {#each found as problem, i (i)}
      <li>
        {#if problem.line !== null && link}
          <button class="l" type="button" onclick={() => jump(problem.line!)}
            >{t('yaml_line', { line: String(problem.line) })}</button
          >
        {:else if problem.line !== null}
          {t('yaml_line', { line: String(problem.line) })}
        {/if}
        <span class="m">{problem.path}</span>
        {problem.message}
      </li>
    {/each}
  </ul>
{/snippet}

{#snippet effects(check: ConfigCheck)}
  {#if check.added.length}<p>{t('yaml_add', { list: list(check.added) })}</p>{/if}
  {#if check.removed.length}<p>{t('yaml_remove', { list: list(check.removed) })}</p>{/if}
  {#if check.restarted.length}<p>{t('yaml_restart', { list: list(check.restarted) })}</p>{/if}
  {#if check.removed.some((part) => part.startsWith('connection:'))}
    <p class="w"><Mark state="warn" />{t('yaml_retained')}</p>
  {/if}
{/snippet}

<div class="top">
  <div>
    <h1>{t('yaml_title')}</h1>
    {#if engineer}<p class="soft">{t('yaml_intro')}</p>{/if}
  </div>
  {#if engineer}
    <button class="b" type="button" onclick={load}>{t('yaml_reload')}</button>
  {/if}
</div>

{#if !engineer}
  <p>{t('yaml_engineers')}</p>
{:else}
  {#if loadError}
    <p class="f" role="alert"><Mark state="fault" />{loadMessage(loadError)}</p>
  {:else if !file}
    <p>{t('yaml_loading')}</p>
  {:else}
    {#if file.reason}
      <p class="w" role="status"><Mark state="warn" />{t(REASONS[file.reason])}</p>
    {/if}
    {#if file.running.state === 'differs'}
      <div class="said">
        <p class="w"><Mark state="warn" />{t('yaml_differs')}</p>
        {#if file.running.check}
          {#if file.running.check.refused !== null}
            <p>{t('yaml_refused', { reason: file.running.check.refused })}</p>
          {/if}
          {@render diagnostics(file.running.check.diagnostics, false)}
          {@render effects(file.running.check)}
        {/if}
      </div>
    {:else if file.running.state === 'unknown' && file.text !== null}
      <p class="soft">{t('yaml_unknown')}</p>
    {/if}
  {/if}

  {#if d.stale && file?.text != null}
    <div class="said" role="alert">
      <p class="w"><Mark state="warn" />{t('yaml_stale')}</p>
      <button class="b" type="button" onclick={openNew}>{t('yaml_open_new')}</button>
    </div>
  {/if}

  {#if text !== null}
    <label class="field" for="config">{t('yaml_text')}</label>
    <p class="soft" id="keys">{t('yaml_keys')}</p>
    <div class="editor">
      <pre class="gutter" aria-hidden="true" bind:this={gutter}>{numbers}</pre>
      <textarea
        id="config"
        name="config"
        wrap="off"
        rows="24"
        spellcheck="false"
        autocapitalize="none"
        autocomplete="off"
        aria-describedby="keys"
        readonly={d.busy === 'apply'}
        value={text}
        bind:this={area}
        oninput={input}
        onscroll={() => (gutter!.scrollTop = area!.scrollTop)}
      ></textarea>
    </div>

    <div class="acts">
      <button class="b" type="button" disabled={!!d.busy || !d.base} onclick={() => checkDraft(d)}
        >{t('yaml_check')}</button
      >
      {#if dirty}
        <button class="b" type="button" disabled={d.busy === 'apply'} onclick={discard}
          >{t('yaml_discard')}</button
        >
      {/if}
    </div>

    <p role="status" tabindex="-1" bind:this={status}>
      {#if d.busy === 'check'}
        {t('yaml_checking')}
      {:else if d.busy === 'apply'}
        {t('yaml_applying')}
      {:else if d.done}
        <Mark state="ok" />{t(d.done === 'applied' ? 'yaml_applied' : 'yaml_unchanged')}
      {/if}
    </p>
  {/if}

  {#if d.problem}
    <div class="said" role="alert">
      {#each explain(d.problem) as sentence, i (i)}
        <p class={{ f: i === 0 }}>{#if i === 0}<Mark state="fault" />{/if}{sentence}</p>
      {/each}
      {@render diagnostics((d.problem.error.body as Body | undefined)?.diagnostics ?? [], true)}
    </div>
  {/if}

  <!-- Always there: a screen reader says only what appears in a region that it already knows. -->
  <div class="said" aria-live="polite">
    {#if current}
      {#if current.diagnostics.length}
        <h2><Mark state="fault" />{t('yaml_problems')}</h2>
        {@render diagnostics(current.diagnostics, true)}
      {/if}
      {#if current.refused !== null}
        <p class="f"><Mark state="fault" />{t('yaml_refused', { reason: current.refused })}</p>
      {/if}
      {#if valid}
        <p><Mark state="ok" />{t('yaml_valid')}</p>
        {@render effects(current)}
        {#if !changes}<p>{t('yaml_no_parts')}</p>{/if}
      {/if}
    {/if}
  </div>

  {#if rows.length}
    <h2 id="changes">{t('yaml_changes')}</h2>
    <p class="soft">{t('yaml_marks')}</p>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (it scrolls) -->
    <div class="diff" tabindex="0" role="region" aria-labelledby="changes">
      {#each rows.slice(0, MOST_ROWS) as row, i (i)}
        {#if 'skipped' in row}
          <div class="soft">⋯ {count(prefs.lang, 'yaml_skipped', row.skipped)}</div>
        {:else}
          <div class={{ a: row.op === '+', d: row.op === '-' }}
            >{#if row.op !== ' '}<span class="unseen"
                >{t(row.op === '+' ? 'yaml_added_line' : 'yaml_removed_line')}</span
              >{/if}{`${row.op} ${visible(row.line, row.op)}`}</div
          >
        {/if}
      {/each}
      {#if rows.length > MOST_ROWS}
        <div class="soft">{count(prefs.lang, 'yaml_more', rows.length - MOST_ROWS)}</div>
      {/if}
    </div>
  {/if}

  {#if valid && (dirty || differs) && !d.stale && file?.writable}
    <div class="apply">
      <label class="field">
        {t('yaml_note')}
        <input name="note" maxlength={MAX_NOTE} bind:value={d.note} readonly={d.busy === 'apply'} />
      </label>
      {#if noteLong}<p class="f" role="alert">{t('yaml_note_long')}</p>{/if}
      <button class="b p" type="button" disabled={!!d.busy || noteLong} onclick={apply}>
        {changes ? count(prefs.lang, 'yaml_apply', changes) : t('yaml_apply_file')}
      </button>
    </div>
  {/if}

  {#if d.kept !== null}
    <div class="said">
      <label class="field">
        {t('yaml_kept')}
        <textarea name="kept" class="m" rows="10" wrap="off" readonly value={shown(d.kept)}></textarea>
      </label>
      <button class="b" type="button" onclick={removeCopy}>{t('yaml_kept_remove')}</button>
    </div>
  {/if}
{/if}

<style>
  .said {
    display: grid;
    gap: 8px;
    justify-items: start;
    margin-block: 16px;
  }
  .said .field {
    justify-self: stretch;
  }
  .editor {
    position: relative;
    padding-inline-start: 8ch;
    margin-block: 6px 12px;
    background: var(--well);
    border: 1px solid var(--pipe);
    border-radius: 3px;
  }
  .gutter,
  textarea {
    font-family: var(--mono);
    font-size: 15px;
    line-height: 22px;
    tab-size: 4;
  }
  .gutter {
    position: absolute;
    inset: 0 auto 0 0;
    width: 8ch;
    margin: 0;
    padding: 8px 8px 8px 0;
    overflow: hidden;
    text-align: end;
    color: var(--soft);
    border-inline-end: 1px solid var(--rule);
    user-select: none;
  }
  textarea {
    width: 100%;
    padding: 8px;
    border: 0;
    background: var(--well);
    resize: vertical;
    white-space: pre;
  }
  .diff {
    font:
      15px/1.6 var(--mono);
    background: var(--well);
    border: 1px solid var(--rule);
    overflow: auto;
    max-height: 70vh;
    padding: 10px 0;
    margin-block: 10px;
    tab-size: 4;
  }
  .diff div {
    white-space: pre;
    padding: 0 14px;
    min-width: max-content;
  }
  .diff .a {
    background: var(--add);
  }
  .diff .d {
    background: var(--del);
  }
  .apply {
    display: grid;
    gap: 12px;
    justify-items: start;
    margin-block: 24px;
  }
  .apply .field {
    justify-self: stretch;
    max-width: 66ch;
  }
</style>
