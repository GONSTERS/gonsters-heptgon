<script lang="ts">
  import { HEIGHT, line, WIDTH, type History } from '../lib/history';

  /** Only a picture: the details of the point name the lowest and highest value. */
  let { history }: { history: History } = $props();
</script>

<svg viewBox="0 0 {WIDTH} {HEIGHT}" aria-hidden="true"><path d={line(history.points)} /></svg>

<style>
  svg {
    display: block;
    width: 150px;
    height: 28px;
    overflow: visible;
  }
  path {
    fill: none;
    stroke: var(--pipe);
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
