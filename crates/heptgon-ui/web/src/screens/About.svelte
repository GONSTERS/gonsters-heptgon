<script lang="ts">
  import { gateway } from '../lib/gateway.svelte';
  import { t } from '../lib/i18n';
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

<style>
  dt {
    font-weight: 600;
  }
  dd {
    margin: 0 0 10px;
    overflow-wrap: anywhere;
  }
</style>
