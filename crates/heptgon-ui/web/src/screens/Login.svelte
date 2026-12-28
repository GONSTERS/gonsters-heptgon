<script lang="ts">
  import { onMount } from 'svelte';
  import Language from '../components/Language.svelte';
  import { ApiError, get, signIn } from '../lib/api';
  import { duration, t } from '../lib/i18n';
  import { session } from '../lib/session.svelte';

  /** `name`: who was signed in before, `draft`: with unapplied text. `error`: why the start failed. */
  let { name = '', draft = false, error }: { name?: string; draft?: boolean; error?: ApiError } =
    $props();

  // svelte-ignore state_referenced_locally
  let user = $state(name);
  let password = $state('');
  let busy = $state(false);
  // svelte-ignore state_referenced_locally
  let problem = $state.raw<ApiError | 'empty' | undefined>(error);
  let userField: HTMLInputElement;
  let passwordField: HTMLInputElement;

  const focusEmpty = () => (user.trim() ? passwordField : userField).focus();
  onMount(focusEmpty);

  /** The sign-in service of the plant, if the gateway has one. */
  let provider = $state(false);
  onMount(async () => {
    try {
      provider = (await get<{ enabled: boolean }>('/api/oidc')).enabled === true;
    } catch {
      // The form works without it.
    }
  });
  // The server sends the browser back here when that sign-in did not work.
  const failed = new URLSearchParams(location.search).get('sso');

  function message(): string {
    if (!problem) {
      if (failed === 'denied') return t('sso_denied');
      if (failed === 'unavailable') return t('sso_unavailable');
      return session.ended ? t('session_ended') : '';
    }
    if (problem === 'empty') return t('empty_fields');
    switch (problem.code) {
      case 'too_many_attempts':
        return t('too_many_attempts', { wait: duration(problem.retryAfter) });
      case 'bad_credentials':
      case 'directory_unavailable':
      case 'busy':
      case 'no_connection':
        return t(problem.code);
      // The password was right, but the next request had no cookie.
      case 'signed_out':
        return t('no_cookie');
      default:
        return t('sign_in_failed', { code: problem.code });
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    if (!user.trim() || !password) {
      problem = 'empty';
      focusEmpty();
      return;
    }
    busy = true;
    try {
      await signIn(user.trim(), password);
    } catch (e) {
      problem = e as ApiError;
      passwordField.focus();
      passwordField.select();
    } finally {
      busy = false;
    }
  }
</script>

<div class="login">
<h1>{t('sign_in')}</h1>
{#if draft}<p>{t('yaml_kept_session', { user: name })}</p>{/if}
<form onsubmit={submit}>
  <!-- Filled in anew for each message, so that the same one is announced again. -->
  {#key problem}
    {#if message()}<p role="alert" class={{ f: problem || failed }}>{message()}</p>{/if}
  {/key}
  <label class="field">
    {t('user_name')}
    <input
      name="username"
      autocomplete="username"
      autocapitalize="none"
      spellcheck="false"
      bind:value={user}
      bind:this={userField}
    />
  </label>
  <label class="field">
    {t('password')}
    <input
      name="password"
      type="password"
      autocomplete="current-password"
      bind:value={password}
      bind:this={passwordField}
    />
  </label>
  <button class="b p" disabled={busy}>{t('sign_in')}</button>
</form>
{#if provider}<p><a class="b" href="/api/oidc/start">{t('sso_sign_in')}</a></p>{/if}
<div class="language"><Language /></div>
</div>

<style>
  .login {
    max-width: 360px;
    margin: 0 auto;
    padding: 28px;
    border: 1px solid var(--rule);
    border-radius: 8px;
    /* In the middle of the room below the header. */
    position: relative;
    top: max(0px, calc(50vh - 280px));
  }
  form {
    display: grid;
    gap: 18px;
    margin-top: 24px;
  }
  .language {
    margin-top: 24px;
  }
  @media (max-width: 760px) {
    .login {
      padding: 16px;
      top: 0;
    }
  }
</style>
