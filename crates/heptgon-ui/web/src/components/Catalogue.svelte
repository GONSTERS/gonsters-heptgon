<script lang="ts">
  import { get, ApiError } from '../lib/api';
  import { formMessage } from '../lib/draft.svelte';
  import { t } from '../lib/i18n';
  import Mark from './Mark.svelte';

  let failed = $state('');

  async function download(format: 'csv' | 'asyncapi') {
    failed = '';
    try {
      const file = await get<{ name: string; text: string }>(`/api/catalogue?format=${format}`);
      const link = document.createElement('a');
      link.href = URL.createObjectURL(new Blob([file.text], { type: 'text/plain;charset=utf-8' }));
      link.download = file.name;
      link.click();
      URL.revokeObjectURL(link.href);
    } catch (e) {
      failed = (e as ApiError).code;
    }
  }
</script>

<details>
  <summary>{t('catalogue')}</summary>
  <p class="soft">{t('catalogue_help')}</p>
  <div class="acts">
    <button type="button" class="b" onclick={() => download('csv')}>{t('catalogue_csv')}</button>
    <button type="button" class="b" onclick={() => download('asyncapi')}>{t('catalogue_asyncapi')}</button>
  </div>
  {#if failed}<p class="f" role="alert"><Mark state="fault" />{formMessage(failed)}</p>{/if}
</details>

<style>
  summary {
    cursor: pointer;
  }
  details > * + * {
    margin-top: 10px;
  }
</style>
