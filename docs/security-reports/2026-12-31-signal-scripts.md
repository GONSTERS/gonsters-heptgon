# Checks of the signal scripts

- **What:** design review and tests of running code that is typed in the web page (ADR-0058).
- **Version:** branch `phase-11/signals`, unreleased.
- **How:** in the dev container, `cargo test -p heptgon-config`, `cargo test -p heptgon-ui` and
  `cargo test -p heptgond --bins derived`. They include property tests with random text and random
  script words, the operation limit with calls that double at each level, and refusals of an apply
  that turns `node.allow_scripts` on.
- **Result:** one gap found during development and fixed before the branch was complete: the web
  page applies the whole config text, so an engineer could have set `node.allow_scripts` there.
  The web service now refuses that. No released version has scripts.
- **Not checked:** no fuzzing run with a coverage-guided fuzzer. No measurement of the CPU time of
  many script points at short intervals. Anybody who can write the config file on the gateway can
  turn scripts on.
