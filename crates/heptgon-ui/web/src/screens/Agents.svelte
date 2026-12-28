<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Mark from '../components/Mark.svelte';
  import { ApiError, get, post, remove } from '../lib/api';
  import { loadMessage } from '../lib/draft.svelte';
  import { moment, plain } from '../lib/format';
  import { t } from '../lib/i18n';
  import { prefs } from '../lib/prefs.svelte';
  import { session } from '../lib/session.svelte';
  import { fromDirectory } from '../lib/account';
  import type { Agent, Scope } from '../lib/types';

  const engineer = session.user?.role === 'engineer';

  let agents = $state.raw<Agent[]>();
  let loadError = $state.raw<ApiError>();
  let failed = $state.raw<ApiError>();
  let name = $state('');
  let scope = $state<Scope>('read');
  let days = $state(90);
  let busy = $state(false);
  /** Only here, so that it is gone with this screen. */
  let created = $state.raw<{ name: string; token: string }>();
  let token = $state<HTMLInputElement>();

  async function load() {
    loadError = undefined;
    try {
      agents = (await get<{ agents: Agent[] }>('/api/agents')).agents;
    } catch (e) {
      loadError = e as ApiError;
    }
  }
  if (engineer) untrack(load);

  async function change(work: () => Promise<void>) {
    busy = true;
    failed = undefined;
    try {
      await work();
    } catch (e) {
      failed = e as ApiError;
    }
    busy = false;
    await load();
  }

  function create(event: SubmitEvent) {
    event.preventDefault();
    change(async () => {
      const answer = await post<{ token: string }>('/api/agents', { name, scope, days });
      created = { name, token: answer.token };
      name = '';
      await tick();
      token?.focus();
    });
  }

  function revoke(name: string) {
    if (!confirm(t('agents_revoke_ask', { name: plain(name) }))) return;
    change(async () => {
      await remove(`/api/agents/${encodeURIComponent(name)}`);
      if (created?.name === name) created = undefined;
    });
  }

  const ERRORS = {
    bad_request: 'agents_err_bad_request',
    agent_exists: 'agents_err_exists',
    too_many_agents: 'agents_err_full',
    not_found: 'agents_err_not_found',
    not_active: 'agents_not_active',
  } as const;
  const message = (error: ApiError) =>
    Object.hasOwn(ERRORS, error.code) ? t(ERRORS[error.code as keyof typeof ERRORS]) : loadMessage(error);
</script>

<div class="top">
  <div>
    <h1>{t('agents_title')}</h1>
    {#if engineer}
      <p class="soft">{t('agents_intro')}</p>
      <p>{t('agents_shows')}</p>
      <p>{t('agents_proposes')}</p>
    {/if}
  </div>
  {#if engineer}<button class="b" type="button" onclick={load}>{t('agents_reload')}</button>{/if}
</div>

{#if !engineer}
  <p>{t('agents_engineers')}</p>
{:else}
  {#if fromDirectory(session.user!.user)}
    <p>{t('account_directory')}</p>
  {:else}
  <form onsubmit={create}>
    <label class="field">
      {t('agents_name')}
      <input name="name" bind:value={name} required maxlength="64" pattern="[a-z0-9_\-]+" autocomplete="off" />
      <span class="soft">{t('agents_name_hint')}</span>
    </label>
    <label class="field">
      {t('agents_scope')}
      <select name="scope" value={scope} onchange={(e) => (scope = e.currentTarget.value as Scope)}>
        <option value="read">{t('agents_scope_read')}</option>
        <option value="propose">{t('agents_scope_propose')}</option>
      </select>
    </label>
    <label class="field">
      {t('agents_days')}
      <input name="days" type="number" min="1" max="365" required bind:value={days} />
    </label>
    <button class="b p" type="submit" disabled={busy}>{t('agents_create')}</button>
  </form>
  {/if}

  {#if failed}<p class="f" role="alert"><Mark state="fault" />{message(failed)}</p>{/if}

  {#if created}
    <section>
      <label class="field">
        {t('agents_token', { name: created.name })}
        <input class="m" readonly value={created.token} bind:this={token} onfocus={(e) => e.currentTarget.select()} />
      </label>
      <p class="w"><Mark state="warn" />{t('agents_once')}</p>
      <button class="b" type="button" onclick={() => (created = undefined)}>{t('agents_done')}</button>
    </section>
  {/if}

  {#if loadError}
    <p class="f" role="alert"><Mark state="fault" />{message(loadError)}</p>
  {:else if !agents}
    <p>{t('agents_loading')}</p>
  {:else if !agents.length}
    <p>{t('agents_empty')}</p>
  {:else}
    <table class="stack">
      <thead>
        <tr>
          <th>{t('agents_name')}</th><th>{t('agents_scope')}</th><th>{t('agents_status')}</th>
          <th>{t('agents_expires')}</th><th>{t('agents_by')}</th>
          <th><span class="unseen">{t('agents_actions')}</span></th>
        </tr>
      </thead>
      <tbody>
        {#each agents as a (a.name)}
          <tr>
            <td class="m"><bdi>{plain(a.name)}</bdi></td>
            <td>{t(`agents_scope_${a.scope}`)}</td>
            <td>
              <Mark state={a.expired ? 'warn' : 'ok'} />{t(a.expired ? 'agents_expired' : 'agents_active')}
            </td>
            <td><time datetime={a.expires}>{moment(a.expires, prefs.lang)}</time></td>
            <td><bdi>{plain(a.created_by)}</bdi></td>
            <td>
              <button class="b" type="button" disabled={busy} onclick={() => revoke(a.name)}
                >{t('agents_revoke', { name: plain(a.name) })}</button
              >
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
{/if}

<style>
  form,
  section {
    display: grid;
    gap: 12px;
    justify-items: start;
    max-width: 66ch;
    margin-bottom: 28px;
  }
  form .field,
  section .field {
    justify-self: stretch;
  }
</style>
