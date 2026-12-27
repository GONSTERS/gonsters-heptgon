<script lang="ts">
  import { signOut } from '../lib/api';
  import { drafts, mayLeave, unsaved } from '../lib/draft.svelte';
  import { t } from '../lib/i18n';
  import { prefs, setTheme, type Theme } from '../lib/prefs.svelte';
  import type { SignedIn } from '../lib/session.svelte';
  import Language from './Language.svelte';

  let { user }: { user: SignedIn } = $props();
  let menu: HTMLDetailsElement;
  let open = $state(false);
  let failed = $state(false);

  function leave(event: Event) {
    if (!menu.contains(event.target as Node)) open = false;
  }

  function key(event: KeyboardEvent) {
    if (event.key !== 'Escape' || !open) return;
    open = false;
    menu.querySelector('summary')?.focus();
  }

  async function out() {
    failed = false;
    const name = user.user;
    // One question: that about the draft also covers the form.
    if (unsaved(drafts[name]) ? !confirm(t('yaml_sign_out')) : !mayLeave()) return;
    try {
      await signOut();
      delete drafts[name];
    } catch {
      failed = true;
    }
  }
</script>

<svelte:window onpointerdown={leave} onfocusin={leave} onkeydown={key} />

<details bind:this={menu} bind:open>
  <summary>{user.user}, {t(`role_${user.role}`)}</summary>
  <div>
    <Language />
    <label class="field">
      {t('theme')}
      <select value={prefs.theme} onchange={(e) => setTheme(e.currentTarget.value as Theme)}>
        <option value="">{t('theme_system')}</option>
        <option value="light">{t('theme_light')}</option>
        <option value="dark">{t('theme_dark')}</option>
      </select>
    </label>
    <p class="help">
      <a href="#manual" onclick={() => (open = false)}>{t('nav_manual')}</a>
      <a href="#about" onclick={() => (open = false)}>{t('nav_about')}</a>
    </p>
    <button class="b" type="button" onclick={out}>{t('sign_out')}</button>
    {#if failed}<p class="f" role="alert">{t('sign_out_failed')}</p>{/if}
  </div>
</details>

<style>
  details {
    position: relative;
  }
  summary {
    display: list-item;
    padding: 10px 0;
    min-height: 44px;
    color: var(--soft);
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  summary:hover {
    text-decoration: underline;
    text-underline-offset: 4px;
  }
  div {
    position: absolute;
    z-index: 1;
    inset: 100% 0 auto auto;
    width: 260px;
    display: grid;
    gap: 16px;
    padding: 16px;
    background: var(--plate);
    border: 1px solid var(--rule);
    border-radius: 3px;
  }
  .help {
    display: flex;
    gap: 16px;
    margin: 0;
  }
  .help a {
    display: inline-block;
    padding: 10px 0;
  }
</style>
