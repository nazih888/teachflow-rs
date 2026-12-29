---
name: Test-driven development
description: Test-driven development — write a failing test first, watch it fail for the right reason, minimal code to green, then refactor with tests staying green
links: verification-before-completion, systematic-debugging
---

For new features, bug fixes and behaviour changes, work red-green-refactor.
If you did not watch the test fail, you don't know it tests the right thing.

## RED — write one failing test
- One minimal test per behaviour, named after the behaviour
  ("rejects empty title"), exercising the public interface — real
  behaviour, not implementation details or mock choreography.
- **Run it and watch it fail for the right reason**: the assertion about
  the missing behaviour, not a typo, import error or broken setup.
  A test that fails for the wrong reason proves nothing.

## GREEN — minimal code
- Write the smallest code that makes this test pass. No speculative
  features, no "while I'm here" improvements.
- Code written before its test: discard it and reimplement from the test.
  (Exceptions, only when the user agrees: throwaway prototypes,
  generated code, pure configuration.)

## Verify, then REFACTOR
- The new test passes **and** the surrounding suite still passes.
- Only then clean up (names, duplication) with tests green after each step.
- Next behaviour → back to RED.

## Good-test rules
- Test behaviour a user/system can observe; one reason to fail per test.
- Include the unhappy path you can foresee (empty, missing, denied).
- Deterministic: no sleeps, no order dependence, no network in unit tests.
- If a test is hard to write, the design is probably tangled — simplify
  the code interface instead of torturing the test.

Adapted from `test-driven-development` in github.com/obra/superpowers
(MIT), condensed for Teachflow.
