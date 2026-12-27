<script lang="ts">
  import { get } from '../lib/api';
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
  import Mark from '../components/Mark.svelte';
  import type { Update } from '../lib/types';

  let update = $state.raw<Update>();
  // Left out if it cannot be asked: the page says nothing that it does not know.
  get<Update>('/api/update').then(
    (answer) => (update = answer),
    () => {},
  );
</script>

<h1>{t('nav_about')}</h1>
<p>{t('about_what')}</p>
<dl>
  <dt>{t('about_gateway')}</dt>
  <dd class="m">{gateway.status?.version ?? t('about_unknown')}</dd>
  <dt>{t('about_ui')}</dt>
  <dd class="m">{__VERSION__}</dd>
  <dt>{t('about_licence')}</dt>
  <dd>{t('about_licence_text')}</dd>
  <dt>{t('about_source')}</dt>
  <dd class="m">GitHub: GONSTERS/gonsters-heptgon</dd>
</dl>

{#if update}
  <h2>{t('about_update')}</h2>
  {#if !update.enabled}
    <p>{t('about_update_off')}</p>
    <pre class="m">update:
  check: true</pre>
  {:else if update.failed}
    <p><Mark state="warn" />{t('about_update_failed')}</p>
  {:else if update.newer}
    <p><Mark state="warn" />{t('about_update_newer', { version: update.latest ?? '' })}</p>
    <p>{t('about_update_how')}</p>
  {:else}
    <p><Mark state="ok" />{t('about_update_current')}</p>
  {/if}
{/if}

<style>
  dt {
    font-weight: 600;
  }
  dd {
    margin: 0 0 10px;
    overflow-wrap: anywhere;
  }
</style>
