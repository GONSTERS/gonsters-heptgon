<script lang="ts">
  import { post, ApiError } from '../lib/api';
  import { formMessage } from '../lib/draft.svelte';
  import { t } from '../lib/i18n';
  import { csv } from '../lib/inventory';
  import type { Identity } from '../lib/types';

  let { ids }: { ids: string[] } = $props();

  let rows = $state<Identity[]>([]);
  let running = $state(false);

  /** One device after another, so that the gateway opens one extra connection at a time. */
  async function ask() {
    running = true;
    rows = [];
    for (const connection of ids) {
      try {
        const found = await post<Identity>(`/api/connections/${encodeURIComponent(connection)}/identity`, {});
        rows.push({ ...found, connection });
      } catch (e) {
        rows.push({ connection, note: (e as ApiError).code });
      }
    }
    running = false;
  }

  function download() {
    const link = document.createElement('a');
    link.href = URL.createObjectURL(new Blob([csv(rows)], { type: 'text/csv;charset=utf-8' }));
    link.download = 'heptgon-inventory.csv';
    link.click();
    URL.revokeObjectURL(link.href);
  }
</script>

<details>
  <summary>{t('inventory')}</summary>
  <p class="soft">{t('inventory_help')}</p>
  <div class="acts">
    <button type="button" class="b" disabled={running} onclick={ask}>{t('inventory_read')}</button>
    {#if rows.length && !running}
      <button type="button" class="b" onclick={download}>{t('inventory_csv')}</button>
    {/if}
  </div>
  {#if running}<p role="status">{t('inventory_running', { done: String(rows.length), all: String(ids.length) })}</p>{/if}
  {#if rows.length}
    <div class="wide">
      <table>
        <thead>
          <tr>
            <th scope="col">{t('inventory_connection')}</th>
            <th scope="col">{t('inventory_vendor')}</th>
            <th scope="col">{t('inventory_model')}</th>
            <th scope="col">{t('inventory_firmware')}</th>
            <th scope="col">{t('inventory_serial')}</th>
            <th scope="col">{t('inventory_name')}</th>
          </tr>
        </thead>
        <tbody>
          {#each rows as row (row.connection)}
            <tr>
              <th scope="row">{row.connection}</th>
              {#if row.note}
                <td colspan="5">{row.note === 'not_supported' ? t('inventory_cannot') : formMessage(row.note)}</td>
              {:else}
                <td>{row.vendor ?? '–'}</td>
                <td>{row.model ?? '–'}</td>
                <td>{row.firmware ?? '–'}</td>
                <td>{row.serial ?? '–'}</td>
                <td>{row.name ?? '–'}</td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</details>

<style>
  summary {
    cursor: pointer;
  }
  details > * + * {
    margin-top: 10px;
  }
  .wide {
    overflow-x: auto;
  }
  th,
  td {
    text-align: left;
    padding: 4px 12px 4px 0;
    vertical-align: top;
  }
</style>
