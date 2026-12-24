<script lang="ts">
  import type { State } from '../lib/parts';

  /** Its own shape for each state, so that colour is not the only sign. Text stands next to it. */
  let { state, big = false }: { state: State; big?: boolean } = $props();
</script>

{#if state !== 'ok'}
  <svg class={['mark', { big }]} viewBox="0 0 16 16" aria-hidden="true">
    {#if state === 'fault'}<path class="fault" d="M8 1 15.5 15H.5Z" />
    {:else}<path class="warn" d="M8 .8 15.2 8 8 15.2.8 8Z" />{/if}
  </svg>
{/if}

<style>
  svg {
    width: 15px;
    height: 15px;
    flex: none;
    vertical-align: -2px;
    margin-inline-end: 6px;
  }
  .big {
    width: 24px;
    height: 24px;
    margin-inline-end: 10px;
  }
  .fault {
    fill: var(--fault);
  }
  .warn {
    fill: none;
    stroke: var(--warn);
    stroke-width: 2.4;
  }
</style>
