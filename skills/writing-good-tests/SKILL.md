---
name: Writing good tests
description: Tests that actually catch bugs — behavior over implementation, deterministic and fast, boundary and failure cases, names that state scenario and expected result, and the would-it-fail sanity check
links: test-driven-development, verification-before-completion, systematic-debugging, refactoring-safely
---

A test that cannot fail proves nothing. Write tests that earn
their keep:

## Test behavior, not wiring
- Assert observable outcomes (results, files written, messages sent),
  not internal call sequences or private structure — refactors then
  stay free.
- One theme per test; a name like `oversize_canvas_is_capped_and_healed`
  states scenario and expectation in one breath.

## Deterministic, fast, isolated
- No sleeps, no network, no wall-clock, no shared state between
  tests. Fake the clock/page/server; inject dependencies.
- Each test sets up its own world (temp dirs, fixtures) so order
  never matters and failures point at one cause.

## Cover the edges that break things
- Empty, missing, oversized, malformed (invalid UTF-8 files, junk
  prefixes), boundary counts (0, 1, max, max+1), and the failure
  path — especially "corrupt input must not crash the reader."
- Error cases are first-class: assert the error/omission, not just
  that something stopped.

## The would-it-fail check
- Before keeping a test, ask: "if I broke this behavior on purpose,
  would this test go red?" If unsure, break it once and watch.
- Tests for learning/kernel code assert invariants (bounded size,
  idempotent healing, verified drafts), not just happy paths.

Pitfalls: testing the mock instead of the system; asserting only
"does not panic"; snapshots nobody reads; one giant test that
fails everywhere at once.
