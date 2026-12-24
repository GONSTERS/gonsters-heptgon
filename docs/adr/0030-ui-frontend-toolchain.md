# ADR-0030: Frontend toolchain and npm policy

- **Status:** Accepted 2026-12-23 (Phase 6.0 stop gate)
- **Date:** 2026-12-23
- **Deciders:** Heptgon maintainers
- **Requirements:** FR-U08, NFR-06, NFR-07. Related: ADR-0003

## Problem

The pages need live tables with up to 20,000 points, multi-step forms and a diff view, offline, on a small gateway. The
project has no JavaScript so far, and npm brings a second supply chain.

## Alternatives considered

| Option | Pros | Cons |
|---|---|---|
| Server-rendered HTML with small scripts | No npm | Point tables and editors become hand-written scripts without types |
| React | Largest ecosystem | Larger runtime; more packages for the same result |
| **Svelte 5, TypeScript, Vite** | Compiled, small output; few direct packages | Smaller ecosystem |
| Rust to WebAssembly | One language | Larger download, weak tooling for accessible tables |

## Decision

1. Svelte, TypeScript and Vite in `crates/heptgon-ui/web`. The output is embedded in the binary; nothing is loaded from
   another host. No Node.js on the gateway.
2. No component library and no CSS framework. Components are written for this product. A new runtime npm package needs a
   reason in its pull request.
3. `package-lock.json` is committed. CI installs with `npm ci --ignore-scripts`, checks licences against the list in
   `deny.toml`, and runs `npm audit`. The npm packages join the SBOM.
4. `cargo build` works without Node.js and then embeds a page that says the UI was not built. Release builds fail if the
   real pages are missing.
5. Browser tests use Playwright (Apache-2.0).

## Trade-offs and consequences

- Two toolchains in the dev container and CI.
- Browsers: Safari 17.5, Firefox 124, Chrome or Edge 123, or later. The colours use the CSS function `light-dark()` and every
  request uses `AbortSignal.any`; Vite's build target changes the syntax only and adds neither to an older browser.
- Automated accessibility checks need `@axe-core/playwright`, which is **MPL-2.0**. It would be test-only and never
  shipped. ADR-0003 requires an approval for MPL: accepting this ADR grants it for that package and `axe-core` only.

## Compatibility and licensing impact

Svelte and Vite are MIT, TypeScript and Playwright Apache-2.0. The fonts Atkinson Hyperlegible Next and Mono are OFL-1.1,
which is not on the ADR-0003 list; accepting this ADR allows OFL-1.1 for bundled fonts, with the licence text shipped.

## Evidence

npm registry, 2026-12-23: svelte 5.63.0 MIT, @playwright/test 1.66.1 Apache-2.0, @axe-core/playwright 4.14.1 MPL-2.0.
Vite 7.3.8 (MIT) is used, not 8, because Vite 8 depends on `lightningcss` (MPL-2.0), which has no approval. TypeScript
6.0.3 (Apache-2.0) is used, not 7, because `svelte-check` 4.8.2 supports 7 only experimentally. Every transitive licence
is allowed, checked 2026-12-24; CI checks it on each change.
