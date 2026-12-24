<script lang="ts">
  import { amount, plain } from '../lib/format';
  import { gateway } from '../lib/gateway.svelte';
  import { limit } from '../lib/health';
  import { count, t } from '../lib/i18n';
  import type { Output } from '../lib/parts';
  import { prefs } from '../lib/prefs.svelte';

  /** `dry`: nothing goes in or out. */
  let { output, dry }: { output: Output; dry: boolean } = $props();
  const { tank, sink } = $derived(output);
  const tone = $derived(tank.state === 'fault' ? 'f' : 'w');
  const loses = $derived(tank.finding?.kind === 'queue_dropping');
  const full = $derived(
    tank.state !== 'ok' && !loses && limit(sink, gateway.rates, prefs.lang, 'reaches_limit'),
  );
</script>

<li class={['tank', { dry }]}>
  <div class={['vat', tank.state, { unknown: tank.level === null }]} aria-hidden="true">
    {#if tank.level}<i style:height="{tank.level}%"></i>{/if}
  </div>
  <div>
    <strong>{tank.waiting ? count(prefs.lang, 'values', sink.queue.depth) : t('nothing_waits')}</strong>
    <p class="of soft">{t('tank_of', { id: plain(sink.id) })}</p>
    {#if tank.waiting}<p>{amount(sink.queue.bytes, sink.queue.max_bytes, prefs.lang)}</p>{/if}
    {#if tank.finding}<p class={tone}>{t(loses ? 'tank_loses' : 'tank_slow')}</p>{/if}
    {#if full}<p class={tone}>{full}</p>{/if}
  </div>
</li>

<style>
  .tank {
    display: grid;
    grid-template-columns: 58px 1fr;
    gap: 14px;
    align-items: end;
  }
  .vat {
    height: 132px;
    border: 2px solid var(--pipe);
    border-top-style: dashed;
    position: relative;
    background: var(--well);
  }
  .unknown {
    border-style: dashed;
  }
  i {
    position: absolute;
    inset: auto 0 0 0;
    background: var(--pipe);
    border-top: 2px solid var(--ink);
  }
  .fault i {
    background: var(--fault);
  }
  .warn i {
    background: var(--warn);
  }
  strong {
    font-size: 19px;
    line-height: 1.2;
    display: block;
    font-weight: 650;
  }
  p {
    font-size: 15px;
    line-height: 1.4;
  }
  /* On a wide screen the pipe shows which output it is. */
  @media (min-width: 961px) {
    .of {
      position: absolute;
      clip-path: inset(50%);
    }
  }
  @media (max-width: 960px) {
    .vat::before {
      content: '';
      position: absolute;
      inset-inline-start: -21px;
      top: 50%;
      width: 20px;
      border-top: 5px solid var(--pipe);
    }
    .dry .vat::before {
      border-top: 2px dashed var(--pipe);
    }
  }
  @media (prefers-reduced-motion: no-preference) {
    i {
      transition: height 0.5s;
    }
  }
</style>
