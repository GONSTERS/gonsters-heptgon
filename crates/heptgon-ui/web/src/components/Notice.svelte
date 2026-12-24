<script lang="ts">
  import { gateway } from '../lib/gateway.svelte';
  import type { Finding } from '../lib/health';
  import { stateOf } from '../lib/parts';
  import Mark from './Mark.svelte';

  let { finding, here = false }: { finding: Finding; here?: boolean } = $props();
  const words = $derived(gateway.say(finding, here));
</script>

<div class="notice">
  <p><strong><Mark state={stateOf(finding.kind)} />{words.title}</strong></p>
  <p>{words.text}</p>
</div>

<style>
  .notice {
    max-width: 66ch;
  }
</style>
