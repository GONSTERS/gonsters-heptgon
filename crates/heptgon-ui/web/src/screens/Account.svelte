<script lang="ts">
  import Mark from '../components/Mark.svelte';
  import { ApiError, post } from '../lib/api';
  import { accountError, fromDirectory } from '../lib/account';
  import { t } from '../lib/i18n';
  import { session } from '../lib/session.svelte';

  let current = $state('');
  let next = $state('');
  let again = $state('');
  let busy = $state(false);
  let problem = $state.raw<ApiError | 'differ'>();
  let changed = $state(false);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    changed = false;
    problem = undefined;
    if (next !== again) return void (problem = 'differ');
    busy = true;
    try {
      await post('/api/password', { current, new: next });
      current = next = again = '';
      changed = true;
    } catch (e) {
      problem = e as ApiError;
    }
    busy = false;
  }
</script>

<h1>{t('account_title')}</h1>
{#if session.user && fromDirectory(session.user.user)}
  <p>{t('account_directory')}</p>
{:else}
<p class="soft">{t('account_about')}</p>
<form onsubmit={submit}>
  {#if problem}
    <p class="f" role="alert"><Mark state="fault" />{problem === 'differ' ? t('account_differ') : accountError(problem)}</p>
  {/if}
  <p role="status">{changed ? t('account_changed') : ''}</p>
  <label class="field"
    >{t('account_current')}<input type="password" autocomplete="current-password" bind:value={current} /></label
  >
  <label class="field"
    >{t('account_new')}<input type="password" autocomplete="new-password" bind:value={next} /></label
  >
  <label class="field"
    >{t('account_again')}<input type="password" autocomplete="new-password" bind:value={again} /></label
  >
  <p class="soft">{t('users_password_rule')}</p>
  <button class="b p" disabled={busy}>{t('account_title')}</button>
</form>
{/if}

<style>
  form {
    display: grid;
    gap: 12px;
    max-width: 360px;
    margin-top: 16px;
    justify-items: start;
  }
  .field {
    width: 100%;
  }
</style>
