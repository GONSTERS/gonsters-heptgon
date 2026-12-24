<script lang="ts">
  import { tick } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import { ApiError, getNews } from '../lib/api';
  import { auditParts, eventParts, eventState } from '../lib/events';
  import { day, moment, time } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { explain } from '../lib/health';
  import { t, type Key } from '../lib/i18n';
  import { poll } from '../lib/poll';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import { session } from '../lib/session.svelte';
  import { keyOf, type Entry } from '../lib/timeline';

  /** Entries that are shown at first, and added with each step. */
  const STEP = 100;

  let table = $state<HTMLElement>();
  let auditError = $state('');
  /** Whether the web service has answered, or failed to. */
  let audited = $state(false);
  let visible = $state(!document.hidden);
  /** How many entries the reader asked for. */
  let wanted = $state(STEP);
  /** Keys of the entries that are shown, the oldest first. */
  let shown = $state.raw<string[]>([]);

  const engineer = $derived(session.user?.role === 'engineer');
  const entries = $derived(
    engineer ? gateway.timeline : gateway.timeline.filter((e) => e.source === 'daemon'),
  );
  const complete = $derived((!!gateway.log || !!gateway.logError || !!gateway.down) && (audited || !engineer));
  const beyond = $derived(Math.max(0, entries.length - wanted));
  /** How many of the oldest are not shown. The oldest one shown that is still there stays the last row. */
  const hidden = $derived.by(() => {
    const places = new Map(entries.map((e, i) => [keyOf(e), i]));
    const oldest = shown.find((key) => places.has(key));
    return oldest === undefined ? beyond : places.get(oldest)!;
  });
  $effect.pre(() => {
    // Without the sign-ins, which come again, the last row is not the right one.
    if (!complete) return;
    // The list grows with new entries only while somebody may read further down.
    const atTop = scrollY <= 0 && !table?.contains(document.activeElement);
    shown = entries.slice(atTop ? Math.max(hidden, beyond) : hidden).map(keyOf);
  });

  const connections = $derived(new Set(gateway.config?.connections.map((c) => c.id)));
  const sinks = $derived(new Set(gateway.config?.sinks.map((s) => s.id)));

  /** The page of what an event is about, while that is in the config. */
  function page({ source, kind, target }: Entry): string | undefined {
    if (source === 'ui') return undefined;
    if (kind === 'connection' && connections.has(target)) return connectionHash(target);
    return kind === 'sink' && sinks.has(target) ? '#outputs' : undefined;
  }

  /** The newest day first, and in it the newest entry. */
  const days = $derived.by(() => {
    const list: { key: string; name: string; entries: Entry[] }[] = [];
    const times = new Map<string, number>();
    for (const entry of entries.slice(hidden)) {
      const name = new Date(entry.ts).toDateString();
      if (list.at(-1)?.name !== name) {
        // After the clock was set back, a day can come again.
        const n = (times.get(name) ?? 0) + 1;
        times.set(name, n);
        list.push({ key: `${name} ${n}`, name, entries: [] });
      }
      list.at(-1)!.entries.push(entry);
    }
    for (const { entries } of list) entries.reverse();
    return list.reverse();
  });

  $effect(() => {
    if (!engineer || !visible) return;
    let left = false;
    const job = poll(async () => {
      try {
        const news = await getNews('/api/audit', gateway.timeline.findLast((e) => e.source === 'ui'));
        if (left) return;
        gateway.takeAudit(news);
        auditError = '';
        audited = true;
      } catch (e) {
        if (left) return;
        // Anything else than an `ApiError` means that the answer had not the form of a log.
        auditError = e instanceof ApiError ? e.code : 'internal';
        audited = true;
        // Somebody has changed the role. The end of this effect stops the requests.
        if (auditError === 'forbidden' && session.user) session.user.role = 'viewer';
        throw e;
      }
    }, 5000);
    return () => {
      left = true;
      job.stop();
      // Somebody else may be signed in when the reader comes back.
      gateway.dropAudit();
      audited = false;
    };
  });

  async function older() {
    const before = table!.querySelectorAll('tr.entry').length;
    wanted += STEP;
    shown = entries.slice(Math.max(0, hidden - STEP)).map(keyOf);
    await tick();
    // The button moves away or is gone.
    const row = table!.querySelectorAll<HTMLElement>('tr.entry')[before];
    if (!row) return;
    row.tabIndex = -1;
    row.focus();
  }
</script>

<svelte:document onvisibilitychange={() => (visible = !document.hidden)} />

{#snippet failed(key: Key, code: string)}
  {const { what, check } = $derived(explain(code, prefs.lang))}
  <p class="note">{t(key)} {what} {check}</p>
{/snippet}

{#snippet remark(key: Key)}
  <tr><td></td><td class="soft">{t(key)}</td></tr>
{/snippet}

<h1>{t('nav_activity')}</h1>
{#if gateway.down}<Notice finding={gateway.down} />{/if}
{#if gateway.old && gateway.status}
  <p class="note">{t('seen', { time: moment(gateway.status.now, prefs.lang) })}</p>
{/if}
{#if !engineer}<p class="note">{t('only_engineers')}</p>{/if}
{#if gateway.logError && !gateway.down}{@render failed('events_failed', gateway.logError)}{/if}
<!-- Without a network the notice above says it. -->
{#if engineer && auditError && auditError !== gateway.down?.code}
  {@render failed('audit_failed', auditError)}
{/if}

{#if entries.length}
  <div bind:this={table}>
    {#each days as { key, entries } (key)}
      <section>
        <h2>{day(entries[0]!.ts, prefs.lang)}</h2>
        <table>
          <thead class="unseen">
            <tr><th>{t('time')}</th><th>{t('event')}</th></tr>
          </thead>
          <tbody>
            {#each entries as entry (keyOf(entry))}
              {const audit = $derived(entry.source === 'ui')}
              {const { before, name, after } = $derived((audit ? auditParts : eventParts)(entry, prefs.lang))}
              {const href = $derived(page(entry))}
              <!-- The web service can answer while the gateway service does not. -->
              <tr class={['entry', { old: gateway.old && !(audit && !auditError) }]}>
                <td class="time"><time datetime={entry.ts}>{time(entry.ts, prefs.lang)}</time></td>
                <td class="what">
                  <!-- No space after the mark, so that all texts begin at one line. -->
                  <Mark state={eventState(entry)} />{before}{#if href}<a class="l" {href}><bdi>{name}</bdi></a>{:else if name}<bdi>{name}</bdi
                    >{/if}{after}
                </td>
              </tr>
              {#if entry.gap}{@render remark(audit ? 'audit_gone' : 'events_gone')}{/if}
              {#if entry.restart}{@render remark(audit ? 'audit_restart' : 'events_restart')}{/if}
            {/each}
          </tbody>
        </table>
      </section>
    {/each}
  </div>
  {#if hidden}<button class="b" type="button" onclick={older}>{t('show_older')}</button>{/if}
{:else if !complete}
  <p class="note">{t('loading')}</p>
{:else if gateway.log && gateway.status}
  <p class="note">{t('no_events', { time: moment(gateway.status.started, prefs.lang) })}</p>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .note {
    margin-block: 10px 18px;
    max-width: 66ch;
  }
  section {
    margin-top: 18px;
  }
  section + section {
    margin-top: 28px;
  }
  h2 {
    margin-bottom: 10px;
  }
  .time {
    width: 1%;
    white-space: nowrap;
    vertical-align: baseline;
  }
  /* The mark hangs before the text. */
  .what,
  .soft {
    padding-inline-start: 33px;
    vertical-align: baseline;
  }
  .what :global(.mark) {
    margin-inline-start: -21px;
  }
  /* Within a sentence: a long name breaks like the text, and the target still has 24 px. */
  .what .l {
    display: inline;
    padding-block: 2px;
  }
  .b {
    margin-top: 18px;
  }
</style>
