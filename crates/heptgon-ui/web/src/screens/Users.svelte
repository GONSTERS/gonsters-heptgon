<script lang="ts">
  import { untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import { ApiError, get, post, put, remove } from '../lib/api';
  import { loadMessage } from '../lib/draft.svelte';
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { accountError } from '../lib/account';
  import { session } from '../lib/session.svelte';

  type User = { user: string; role: 'viewer' | 'engineer' };
  const engineer = session.user?.role === 'engineer';
  const me = session.user?.user;

  let users = $state.raw<User[]>();
  let loadError = $state.raw<ApiError>();
  let failed = $state.raw<ApiError>();
  let done = $state('');
  let busy = $state(false);
  let name = $state('');
  let role = $state<User['role']>('viewer');
  let password = $state('');
  /** The user whose password is being set. */
  let resetting = $state('');
  let fresh = $state('');

  async function load() {
    loadError = undefined;
    try {
      users = await get<User[]>('/api/users');
    } catch (e) {
      loadError = e as ApiError;
    }
  }
  if (engineer) untrack(load);

  async function change(work: () => Promise<unknown>, said: string) {
    if (busy) return false;
    busy = true;
    failed = undefined;
    done = '';
    let ok = false;
    try {
      await work();
      done = said;
      ok = true;
    } catch (e) {
      failed = e as ApiError;
    }
    busy = false;
    await load();
    return ok;
  }

  const path = (user: string) => `/api/users/${encodeURIComponent(user)}`;

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const added = name.trim();
    const ok = await change(
      () => post('/api/users', { user: added, role, password }),
      t('users_added', { name: plain(added) }),
    );
    if (ok) name = password = '';
  }

  async function reset(event: SubmitEvent) {
    event.preventDefault();
    const user = resetting;
    const ok = await change(() => put(path(user), { password: fresh }), t('users_password_set', { name: plain(user) }));
    if (ok) resetting = fresh = '';
  }

  function drop(user: string) {
    if (!confirm(t('users_remove_ask', { name: plain(user) }))) return;
    change(() => remove(path(user)), t('users_removed', { name: plain(user) }));
  }
</script>

<div class="top">
  <div>
    <h1>{t('nav_users')}</h1>
    <p class="soft">{t('users_about')}</p>
  </div>
</div>

{#if !engineer}
  <p>{t('users_engineers')}</p>
{:else}
  {#if loadError}<p class="f" role="alert"><Mark state="fault" />{loadMessage(loadError)}</p>{/if}
  {#if failed}<p class="f" role="alert"><Mark state="fault" />{accountError(failed)}</p>{/if}
  <p role="status">{done}</p>
  {#if !users}
    {#if !loadError}<p>{t('loading')}</p>{/if}
  {:else}
    <table class="stack">
      <thead>
        <tr><th>{t('user_name')}</th><th>{t('users_role')}</th><th>{t('users_actions')}</th></tr>
      </thead>
      <tbody>
        {#each users as u (u.user)}
          <tr>
            <td class="m"><bdi>{plain(u.user)}</bdi>{#if u.user === me}<span class="soft you">{t('users_you')}</span>{/if}</td>
            <td>
              {#if u.user === me}
                {t(`role_${u.role}`)}
              {:else}
                <select
                  aria-label={t('users_role_of', { name: plain(u.user) })}
                  value={u.role}
                  disabled={busy}
                  onchange={(e) => {
                    const next = e.currentTarget.value;
                    change(() => put(path(u.user), { role: next }), t('users_role_set', { name: plain(u.user) }));
                  }}
                >
                  <option value="viewer">{t('role_viewer')}</option>
                  <option value="engineer">{t('role_engineer')}</option>
                </select>
              {/if}
            </td>
            <td>
              {#if u.user === me}
                <a class="l" href="#account">{t('account_title')}</a>
              {:else if resetting === u.user}
                <form class="reset" onsubmit={reset}>
                  <label
                    ><span class="unseen">{t('users_new_password', { name: plain(u.user) })}</span><input
                      type="password"
                      autocomplete="new-password"
                      placeholder={t('users_password_rule')}
                      bind:value={fresh}
                    /></label
                  >
                  <button class="b p" disabled={busy}>{t('users_save')}</button>
                  <button class="l" type="button" onclick={() => (resetting = fresh = '')}>{t('close')}</button>
                </form>
              {:else}
                <span class="acts">
                  <button class="l" type="button" onclick={() => ((resetting = u.user), (fresh = ''))}
                    >{t('users_set_password')} <span class="unseen">{plain(u.user)}</span></button
                  >
                  <button class="l" type="button" disabled={busy} onclick={() => drop(u.user)}
                    >{t('users_remove')} <span class="unseen">{plain(u.user)}</span></button
                  >
                </span>
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}

  <section aria-labelledby="add-user">
    <h2 id="add-user">{t('users_add')}</h2>
    <form class="add" onsubmit={add}>
      <label class="field"
        >{t('user_name')}<input autocomplete="off" autocapitalize="none" spellcheck="false" bind:value={name} /></label
      >
      <label class="field"
        >{t('users_role')}<select bind:value={role}>
          <option value="viewer">{t('role_viewer')}</option>
          <option value="engineer">{t('role_engineer')}</option>
        </select></label
      >
      <label class="field"
        >{t('password')}<input type="password" autocomplete="new-password" bind:value={password} /></label
      >
      <p class="soft">{t('users_password_rule')}</p>
      <button class="b p" disabled={busy}>{t('users_add')}</button>
    </form>
  </section>
{/if}

<style>
  section {
    margin-top: 28px;
  }
  .add {
    display: grid;
    gap: 12px;
    max-width: 360px;
    margin-top: 12px;
    justify-items: start;
  }
  .add .field {
    width: 100%;
  }
  .you {
    margin-inline-start: 8px;
  }
  .reset {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  select {
    width: auto;
  }
</style>
