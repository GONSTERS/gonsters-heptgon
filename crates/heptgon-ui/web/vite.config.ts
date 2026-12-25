import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vitest/config';

export default defineConfig(({ mode }) => ({
  plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
  build: {
    // The content security policy allows neither data: addresses nor inline scripts.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
  },
  // Otherwise the tests get Svelte's server build.
  resolve: mode === 'test' ? { conditions: ['browser'] } : {},
  // Tests compare the error codes with the documentation, the rest with the source of the services.
  server: mode === 'test' ? { fs: { allow: ['.', '../src', '../../../docs', '../../../schemas', '../../heptgon-core/src'] } } : {},
  test: {
    // The browser tests in `e2e` need the real services.
    exclude: ['e2e/**', 'node_modules/**'],
    environment: 'happy-dom',
    // Otherwise style sheets are empty in the tests.
    css: true,
    environmentOptions: { happyDOM: { url: 'https://gw.example:8443/' } },
  },
}));
