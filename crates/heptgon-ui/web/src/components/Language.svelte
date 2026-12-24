<script lang="ts">
  import { t } from '../lib/i18n';
  import { prefs, setLang, type Lang } from '../lib/prefs.svelte';
</script>

<label class="field">
  {t('language')}
  <select value={prefs.lang} onchange={(e) => setLang(e.currentTarget.value as Lang)}>
    <option value="en" lang="en">English</option>
    <option value="id" lang="id">Bahasa Indonesia</option>
  </select>
</label>
