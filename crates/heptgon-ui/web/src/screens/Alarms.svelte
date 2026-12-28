<script lang="ts">
  import Mark from '../components/Mark.svelte';
  import Notice from '../components/Notice.svelte';
  import { ApiError, get } from '../lib/api';
  import { moment, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { explain } from '../lib/health';
  import { t } from '../lib/i18n';
  import { poll } from '../lib/poll';
  import { prefs } from '../lib/prefs.svelte';
  import { connectionHash } from '../lib/route';
  import type { Alarm } from '../lib/types';

  let alarms = $state.raw<Alarm[]>();
  let failed = $state('');

  $effect(() => {
    let left = false;
    const job = poll(async () => {
      try {
        const answer = await get<{ alarms: Alarm[] }>('/api/alarms');
        if (left) return;
        alarms = answer.alarms;
        failed = '';
      } catch (e) {
        if (!left) failed = e instanceof ApiError ? e.code : 'internal';
        throw e;
      }
    }, 5000);
    return () => {
      left = true;
      job.stop();
    };
  });

  const connections = $derived(new Set(gateway.config?.connections.map((c) => c.id)));
  const stateOf = (a: Alarm) =>
    a.active === true ? 'alarms_active' : a.active === false ? 'alarms_ended' : 'alarms_event';
</script>

<h1>{t('nav_alarms')}</h1>
{#if gateway.down}<Notice finding={gateway.down} />{/if}
<p class="note">{t('alarms_note')}</p>
{#if failed && !gateway.down}
  {const { what, check } = $derived(explain(failed, prefs.lang))}
  <p class="note">{t('alarms_failed')} {what} {check}</p>
{/if}

{#if alarms?.length}
  <div class="scroll">
    <table class="stack" aria-label={t('nav_alarms')}>
      <thead>
        <tr>
          <th>{t('alarms_state')}</th>
          <th>{t('time')}</th>
          <th>{t('alarms_severity')}</th>
          <th>{t('alarms_connection')}</th>
          <th>{t('alarms_source')}</th>
          <th>{t('alarms_message')}</th>
        </tr>
      </thead>
      <tbody>
        {#each alarms as alarm, i (i)}
          {const at = $derived(alarm.ts ?? alarm.ets)}
          <tr class={{ old: !!failed }}>
            <td><Mark state={alarm.active ? 'warn' : 'ok'} />{t(stateOf(alarm))}</td>
            <td class="time"><time datetime={at}>{moment(at, prefs.lang)}</time></td>
            <td class="m">{alarm.severity}</td>
            <td>
              {#if connections.has(alarm.connection)}
                <a class="l" href={connectionHash(alarm.connection)}><bdi>{plain(alarm.connection)}</bdi></a>
              {:else}<bdi>{plain(alarm.connection)}</bdi>{/if}
            </td>
            <td><bdi>{plain(alarm.source)}</bdi></td>
            <td><bdi>{plain(alarm.message)}</bdi></td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{:else if alarms}
  <p class="note">{t('alarms_none')}</p>
{:else if !failed}
  <p class="note">{t('loading')}</p>
{/if}

<style>
  h1 {
    margin-bottom: 18px;
  }
  .note {
    margin-block: 10px 18px;
    max-width: 66ch;
  }
  .scroll {
    overflow-x: auto;
  }
  .time {
    white-space: nowrap;
  }
</style>
