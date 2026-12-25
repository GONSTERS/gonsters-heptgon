<script lang="ts">
  import { untrack } from 'svelte';
  import Notice from '../components/Notice.svelte';
  import PointTable from '../components/PointTable.svelte';
  import { ApiError, get } from '../lib/api';
  import { hasTopics, protocol } from '../lib/connections';
  import { age, clock, formatNumber, moment, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { explain } from '../lib/health';
  import { remember, type History } from '../lib/history';
  import { count, t } from '../lib/i18n';
  import { poll } from '../lib/poll';
  import { prefs } from '../lib/prefs.svelte';
  import { editHash } from '../lib/route';
  import { session } from '../lib/session.svelte';
  import type { ConnectionValues } from '../lib/types';

  /** `search`: what the search field has at the start. */
  let { id, search = '' }: { id: string; search?: string } = $props();

  const PAGE = 200;
  /** For one answer, and until the last one counts as old. */
  const LIMIT = 10_000;

  let typed = $state(untrack(() => search));
  let q = $state(untrack(() => search.trim()));
  let offset = $state(0);
  let answer = $state.raw<{
    page: ConnectionValues;
    /** Of the first point in it. */
    offset: number;
    histories: Map<string, History>;
    since: string;
    /** By the clock of the browser: when it came. */
    at: number;
  }>();
  let error = $state('');
  /**
   * Until values come again: another error says nothing about the config. Not by the status, because
   * a gateway that starts answers before it has registered its connections.
   */
  let removed = $state(false);

  const connection = $derived(gateway.status?.connections.find((c) => c.id === id));
  const known = $derived(gateway.config?.connections.find((c) => c.id === id));
  const online = $derived(connection?.state === 'online');
  const late = $derived.by(() => {
    // Looks at the time again with each status.
    void gateway.status;
    return !!answer && performance.now() - answer.at > LIMIT;
  });
  const old = $derived(gateway.old || !!error || late);
  const number = (n: number) => formatNumber(n, prefs.lang);

  $effect(() => {
    const wanted = typed.trim();
    if (wanted === q) return;
    const timer = setTimeout(() => {
      q = wanted;
      offset = 0;
    }, 300);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    const first = offset;
    const query = new URLSearchParams({ q, offset: String(first), limit: String(PAGE) });
    const path = `/api/connections/${encodeURIComponent(id)}/values?${query}`;
    const left = new AbortController();
    let last: typeof answer;
    const job = poll(async () => {
      try {
        const page = await get<ConnectionValues>(path, LIMIT, left.signal);
        if (left.signal.aborted) return;
        error = '';
        removed = false;
        if (first > 0 && !page.values.length) {
          offset = Math.max(0, Math.ceil(page.total / PAGE) - 1) * PAGE;
          return;
        }
        const paused = !!last && age(last.page.now, page.now) > LIMIT / 1000;
        const histories = remember(last?.histories ?? new Map(), page, online && !gateway.old, paused);
        const since = last?.since ?? page.now;
        answer = last = { page, offset: first, histories, since, at: performance.now() };
      } catch (e) {
        if (left.signal.aborted) return;
        // Anything else than an `ApiError` means that the answer had not the form of values.
        error = e instanceof ApiError ? e.code : 'daemon_invalid';
        if (error === 'not_found') {
          removed = true;
          answer = last = undefined;
        }
        throw e;
      }
    }, 2000);
    return () => {
      job.stop();
      left.abort();
    };
  });

  function range({ page: { values, total }, offset }: NonNullable<typeof answer>): string {
    if (total <= PAGE) return count(prefs.lang, 'n_points', total);
    const [from, to] = [offset + 1, offset + values.length].map(number);
    return t('range', { from: from!, to: to!, total: number(total) });
  }
</script>

{#snippet fact(label: string, value: string, code = false)}
  <div>
    <dt>{label}</dt>
    <dd class={{ m: code }}><bdi>{value}</bdi></dd>
  </div>
{/snippet}

{#snippet turn(key: 'previous' | 'next', to: number, possible: boolean)}
  <!-- Not `disabled`, which would take the focus away at the last page. -->
  <button class="b" type="button" aria-disabled={!possible} onclick={() => possible && (offset = to)}
    >{t(key)}</button
  >
{/snippet}

<p class="back"><a class="l" href="#connections">{t('all_connections')}</a></p>
<h1><bdi>{plain(id)}</bdi></h1>
{#if session.user?.role === 'engineer' && !removed}
  <p class="add"><a class="b" href={editHash('connection', id)}>{t('edit_link', { id: plain(id) })}</a></p>
{/if}
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if removed}
  <p>{t('removed')}</p>
  <div class="acts"><a class="b p" href="#connections">{t('open_connections')}</a></div>
{:else if !gateway.status || !(connection || answer || error)}
  {#if !gateway.down}<p>{t('loading')}</p>{/if}
{:else}
  <div class={{ old }}>
    {#if !gateway.down}
      {#each gateway.found.filter((f) => f.target === id && f.kind.startsWith('connection_')) as finding (finding.kind)}
        <Notice {finding} here />
      {/each}
    {/if}
    {#if error && !gateway.down}
      {const { what, check } = $derived(explain(error, prefs.lang))}
      <p class="notes">{what} {check}</p>
    {/if}
    {#if old}
      <p class="notes">
        {t('seen', { time: moment((answer?.page ?? gateway.status).now, prefs.lang) })}
      </p>
    {:else if !online && connection?.state !== 'degraded' && answer?.page.values.some((v) => v.value !== null)}
      <p class="notes">{t('last_received')}</p>
    {/if}

    <dl id="facts">
      {#if known}
        {@render fact(t('protocol'), protocol(known.connector))}
        {@render fact(t('asset'), plain(known.asset), true)}
      {/if}
      {#if connection && online}
        {@render fact(t('online_since'), clock(connection.since, gateway.status.now, prefs.lang))}
      {/if}
      <!-- Some connectors only listen and never read. -->
      {#if connection?.reads}
        {const failed = $derived(Object.values(connection.read_errors).reduce((sum: number, n) => sum + (n ?? 0), 0))}
        {@render fact(
          t('failed_reads'),
          t('of', { used: number(failed), max: number(connection.reads) }),
        )}
      {/if}
    </dl>

    <div class="bar">
      <label class="field">{t('find_point')}<input type="search" maxlength="256" bind:value={typed} /></label>
      {#if answer}
        <p class="count n" role="status">{answer.page.total || !q ? range(answer) : t('no_such_point')}</p>
        {#if answer.page.total > PAGE}
          <div class="acts pages">
            {@render turn('previous', offset - PAGE, offset > 0)}
            {@render turn('next', offset + PAGE, offset + PAGE < answer.page.total)}
          </div>
        {/if}
      {/if}
    </div>
    {#if !answer}
      {#if !error}<p>{t('loading')}</p>{/if}
    {:else if answer.page.values.length}
      <PointTable
        page={answer.page}
        histories={answer.histories}
        since={answer.since}
        current={online && !old}
        {old}
        topics={hasTopics(gateway.status, gateway.config)}
      />
    {/if}
  </div>
{/if}

<style>
  .back {
    margin: -10px 0 4px;
  }
  .back .l {
    display: inline-flex;
    align-items: center;
    min-height: 44px;
  }
  .add {
    margin-bottom: 18px;
  }
  h1 {
    margin-bottom: 18px;
  }
  .acts:not(.pages) {
    margin-top: 18px;
  }
  .notes {
    margin-top: 10px;
    max-width: 66ch;
  }
  #facts {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 36px;
    margin: 22px 0;
  }
  #facts div {
    display: flex;
    gap: 8px;
  }
  dt {
    color: var(--soft);
    flex: none;
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 12px 24px;
    margin-bottom: 18px;
  }
  .field {
    flex: 0 1 340px;
  }
  .count {
    padding-bottom: 10px;
  }
  .pages {
    margin-inline-start: auto;
  }
  @media (max-width: 760px) {
    #facts {
      flex-direction: column;
    }
    .field {
      flex-basis: 100%;
    }
    .pages {
      margin: 0;
    }
  }
</style>
