const SLOWEST = 10_000;

/**
 * Calls `fn` now and then `ms` after each call has ended, so calls never overlap. It rests while
 * the tab is hidden and calls at once when the tab is visible again. After an error of `fn` the
 * pause doubles, up to 10 s, until a call works.
 */
export function poll(fn: () => Promise<unknown>, ms: number): { stop(): void } {
  let stopped = false;
  let running = false;
  let pause = ms;

  async function run() {
    clearTimeout(timer);
    if (stopped || running || document.hidden) return;
    running = true;
    try {
      await fn();
      pause = ms;
    } catch {
      pause = Math.max(ms, Math.min(pause * 2, SLOWEST));
    }
    running = false;
    if (!stopped) timer = setTimeout(run, pause);
  }

  // Not called right here: in an effect of Svelte, what `fn` reads would start the effect again.
  let timer = setTimeout(run);
  document.addEventListener('visibilitychange', run);
  return {
    stop() {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', run);
    },
  };
}
