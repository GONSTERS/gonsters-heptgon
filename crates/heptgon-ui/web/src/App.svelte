<script lang="ts">
  import { MediaQuery } from 'svelte/reactivity';
  import Language from './components/Language.svelte';
  import Menu from './components/Menu.svelte';
  import Palette from './components/Palette.svelte';
  import { ApiError, checkUser, resume } from './lib/api';
  import { drafts, mayLeave, openForm, unsaved } from './lib/draft.svelte';
  import { gateway, watchGateway } from './lib/gateway.svelte';
  import { t } from './lib/i18n';
  import { FOR_ENGINEERS, GROUPS, parse, type Route } from './lib/route';
  import { session } from './lib/session.svelte';
  import About from './screens/About.svelte';
  import Activity from './screens/Activity.svelte';
  import Agents from './screens/Agents.svelte';
  import Alarms from './screens/Alarms.svelte';
  import Assets from './screens/Assets.svelte';
  import Changes from './screens/Changes.svelte';
  import Connection from './screens/Connection.svelte';
  import Connections from './screens/Connections.svelte';
  import Edit from './screens/Edit.svelte';
  import Login from './screens/Login.svelte';
  import Manual from './screens/Manual.svelte';
  import Outputs from './screens/Outputs.svelte';
  import Overview from './screens/Overview.svelte';
  import Proposals from './screens/Proposals.svelte';
  import Fleet from './screens/Fleet.svelte';
  import Start from './screens/Start.svelte';
  import Yaml from './screens/Yaml.svelte';

  let starting = $state(true);
  let startError = $state.raw<ApiError>();
  let route = $state.raw(current());
  /** Of the screen that is shown. */
  let hash = location.hash;
  let main = $state<HTMLElement>();
  /** Which entry of the history is shown, to go back to it when leaving it is refused. */
  let at: number = history.state?.at ?? 0;
  history.replaceState({ at }, '');
  let lastUser = $state('');
  let shown = false;

  function current(): Route {
    const route = parse(location.hash);
    if (route) return route;
    history.replaceState(null, '', '#overview');
    return { name: 'overview' };
  }

  function title(): string {
    if (!session.user) return t('sign_in');
    if (route.name === 'start') return t('start_title');
    if (route.name === 'edit') {
      if (route.id === undefined) return t(`edit_add_${route.kind}`);
      return t(`edit_${route.kind}`, { id: route.id });
    }
    return route.name === 'connection' ? route.id : t(`nav_${route.name}`);
  }

  function move() {
    // Also what going back below sets off: the screen is that one already.
    if (location.hash === hash) return;
    // An entry without a number is new: a link.
    const next: number = history.state?.at ?? at + 1;
    if (!mayLeave()) return history.go(at - next);
    route = current();
    hash = location.hash;
    at = next;
    history.replaceState({ at }, '');
  }

  resume()
    .catch((e: ApiError) => {
      if (e.code !== 'signed_out') startError = e;
    })
    .finally(() => (starting = false));

  $effect(() => {
    if (!session.user) return;
    lastUser = session.user.user;
    startError = undefined;
    return watchGateway();
  });

  // Only another fault or target is said, not each new duration, and nothing at the start.
  let said = $state('');
  let last = '';
  $effect(() => {
    const first = gateway.down ?? gateway.found[0];
    const next = first ? `${first.kind} ${first.target}` : '';
    if (next === last) return;
    said = first && last ? gateway.say(first).title : '';
    last = next;
  });
  // Spoken by then. Who reads through the page later must not find an old text.
  $effect(() => {
    if (!said) return;
    const timer = setTimeout(() => (said = ''), 10_000);
    return () => clearTimeout(timer);
  });

  // A new screen: from its top, with the focus on its heading. Not when the page was just opened.
  $effect(() => {
    void route;
    if (starting) return;
    const opened = !shown;
    shown = true;
    if (!session.user || opened) return;
    scrollTo(0, 0);
    const heading = document.querySelector<HTMLElement>('main h1');
    if (heading) {
      heading.tabIndex = -1;
      heading.focus();
    }
  });

  // The same width as in base.css. There the menu stands before the navigation, also for the keyboard.
  const narrow = new MediaQuery('max-width: 960px', false);

  let checked = -Infinity;
  function seen() {
    // A change of tabs gives two events, a change of windows only the focus.
    if (document.hidden || performance.now() - checked < 1000) return;
    checked = performance.now();
    // When that fails, the usual requests tell why.
    checkUser().catch(() => {});
  }

  const allowed = (screen: (typeof GROUPS)[number][1][number]) =>
    !FOR_ENGINEERS.includes(screen) || session.user?.role === 'engineer';
  const groups = $derived(
    GROUPS.map(([name, screens]) => [name, screens.filter(allowed)] as const).filter(([, screens]) => screens.length),
  );
  /** Connections with something wrong. */
  const wrong = $derived(
    new Set(gateway.found.filter((f) => f.kind.startsWith('connection_')).map((f) => f.target)).size,
  );
  let palette = $state<ReturnType<typeof Palette>>();

  function skip(event: MouseEvent) {
    // The address names the screen, so the link must not change it.
    event.preventDefault();
    main?.focus();
  }
</script>

<svelte:head><title>{title()} - Heptgon</title></svelte:head>
<svelte:window
  onhashchange={move}
  onpopstate={() => {
    // Between two equal addresses no `hashchange` follows.
    if (location.hash === hash) at = history.state?.at ?? at;
  }}
  onfocus={seen}
  onbeforeunload={(event) => {
    if (openForm.changed() || Object.values(drafts).some(unsaved)) event.preventDefault();
  }}
/>
<svelte:document onvisibilitychange={seen} />

{#snippet menu()}
  {#key session.user}<Menu user={session.user!} />{/key}
{/snippet}

{#if !starting}
  <a class="skip" href="#main" onclick={skip}>{t('skip')}</a>
  <div class={{ app: !!session.user }}>
  <header>
    <b>Heptgon</b>
    {#if session.user}
      {#if session.node}<span class="m">{session.node}</span>{/if}
      {#if narrow.current}{@render menu()}{/if}
      <nav aria-label={t('nav')}>
        {#each groups as [group, screens] (group)}
          <div class="group">
            <span id="nav-{group}">{t(`nav_group_${group}`)}</span>
            {#each screens as screen (screen)}
              <a
                href="#{screen}"
                data-n={screen === 'connections' && wrong ? wrong : undefined}
                aria-current={route.name === screen
                  ? 'page'
                  : (route.name === 'connection' && screen === 'connections') ||
                      (route.name === 'edit' && screen === (route.kind === 'sink' ? 'outputs' : 'connections'))
                    ? 'true'
                    : undefined}>{t(`nav_${screen}`)}</a
              >
            {/each}
          </div>
        {/each}
      </nav>
      {#if !narrow.current}{@render menu()}{/if}
    {/if}
  </header>
  <div class="column">
  {#if session.user}
    <div class="search">
      <button type="button" aria-keyshortcuts="Control+K Meta+K" onclick={() => palette!.show()}>
        <span>{t('search_all')}</span><kbd aria-hidden="true">Ctrl K</kbd>
      </button>
    </div>
    {#key session.user}<Palette bind:this={palette} screens={groups.flatMap(([, screens]) => screens)} />{/key}
  {/if}
  <p class="unseen" role="status">{said}</p>
  <main id="main" tabindex="-1" bind:this={main}>
    <!-- Another user begins with new screens. -->
    {#key session.user}
      {#if !session.user}
        <Login
          name={session.ended ? lastUser : ''}
          draft={session.ended && unsaved(drafts[lastUser])}
          error={startError}
        />
        <div class="language"><Language /></div>
      {:else if route.name === 'overview'}
        <Overview />
      {:else if route.name === 'start'}
        <Start />
      {:else if route.name === 'outputs'}
        <Outputs />
      {:else if route.name === 'connections'}
        <Connections />
      {:else if route.name === 'connection'}
        {#key route}<Connection id={route.id} search={route.search} />{/key}
      {:else if route.name === 'edit'}
        {#key route}<Edit kind={route.kind} id={route.id} />{/key}
      {:else if route.name === 'assets'}
        <Assets />
      {:else if route.name === 'yaml'}
        <Yaml />
      {:else if route.name === 'changes'}
        <Changes />
      {:else if route.name === 'alarms'}
        <Alarms />
      {:else if route.name === 'agents'}
        <Agents />
      {:else if route.name === 'proposals'}
        <Proposals />
      {:else if route.name === 'manual'}
        <Manual />
      {:else if route.name === 'fleet'}
        <Fleet />
      {:else if route.name === 'about'}
        <About />
      {:else}
        <Activity />
      {/if}
    {/key}
  </main>
  </div>
  </div>
{/if}
