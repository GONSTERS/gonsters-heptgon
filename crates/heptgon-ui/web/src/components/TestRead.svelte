<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { reasonText } from '../lib/connections';
  import { moment, plain } from '../lib/format';
  import { t, tables, type Key } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { Probe, type Drafted } from '../lib/probe.svelte';
  import type { TestResult } from '../lib/types';
  import Mark from './Mark.svelte';

  /** A result is of `of`: another value drops it. */
  let { draft, of, mqtt }: { draft: Drafted; of: unknown; mqtt: boolean } = $props();

  const probe = new Probe<{ results: TestResult[] }>();
  $effect(() => {
    void of;
    untrack(probe.drop);
  });
  onDestroy(probe.drop);

  const quality = (q: string) =>
    Object.hasOwn(tables.en, `quality_${q}`) ? t(`quality_${q}` as Key) : plain(q);
  function shown(value: unknown): string {
    if (value === null || value === undefined) return '–';
    // shortcut: JSON numbers above 2^53 arrive rounded; send them as text if the last digits matter.
    const rounded =
      typeof value === 'number' && Number.isInteger(value) && !Number.isSafeInteger(value);
    const text = typeof value === 'object' ? JSON.stringify(value) : String(value);
    return (rounded ? '≈ ' : '') + plain(text.slice(0, 256)) + (text.length > 256 ? '…' : '');
  }
</script>

<p class="w"><Mark state="warn" />{t('read_warning')}</p>
{#if mqtt}<p class="soft">{t('read_mqtt')}</p>{/if}
<div class="acts">
  <button
    class="b"
    type="button"
    aria-disabled={probe.busy}
    onclick={() => probe.run(draft, '/api/config/test-read')}>{t('read_values')}</button
  >
</div>
<p role="status">
  {probe.busy
    ? t('read_running')
    : probe.done
      ? t('read_at', { time: moment(probe.done.at.toISOString(), prefs.lang) })
      : ''}
</p>
{#if probe.failed}<p class="f" role="alert"><Mark state="fault" />{probe.failed()}</p>{/if}
{#if probe.done}
  {#if probe.done.answer.results.length}
    <div class="scroll">
      <table>
        <thead>
          <tr>
            <th scope="col">{t('point')}</th>
            <th scope="col">{t('value')}</th>
            <th scope="col">{t('quality')}</th>
            <th scope="col">{t('reason')}</th>
          </tr>
        </thead>
        <tbody>
          {#each probe.done.answer.results as r, i (i)}
            <tr>
              <td class="m"><bdi>{plain(r.point)}</bdi></td>
              <td class="m"><bdi>{shown(r.value)}</bdi></td>
              <td
                ><Mark
                  state={r.quality === 'good' ? 'ok' : r.quality === 'bad' ? 'fault' : 'warn'}
                />{quality(r.quality)}</td
              >
              <td>{r.reason ? reasonText(r.reason, prefs.lang) : ''}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <p>{t('read_empty')}</p>
  {/if}
{/if}
