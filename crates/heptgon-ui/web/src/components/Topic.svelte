<script lang="ts">
  import { plain } from '../lib/format';
  import { t } from '../lib/i18n';

  /** A topic with a button that copies it. `label`: the name of the button, if its text is not enough. */
  let { topic, label }: { topic: string; label?: string } = $props();
  let shown: HTMLElement;
  let said = $state<'' | 'copied' | 'copy_by_hand'>('');

  async function copy() {
    said = '';
    try {
      await navigator.clipboard.writeText(topic);
      said = 'copied';
    } catch {
      getSelection()?.selectAllChildren(shown);
      said = 'copy_by_hand';
    }
  }

  $effect(() => {
    if (!said) return;
    const timer = setTimeout(() => (said = ''), 4000);
    return () => clearTimeout(timer);
  });
</script>

<span class="m topic" bind:this={shown}><bdi>{plain(topic)}</bdi></span>
<span class="copy">
  <button class="b" type="button" aria-label={label} onclick={copy}>{t('copy_topic')}</button>
  <span role="status">{said && t(said)}</span>
</span>

<style>
  .copy {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
  }
</style>
