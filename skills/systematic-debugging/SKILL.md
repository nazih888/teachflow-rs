---
name: Systematic debugging
description: Systematic debugging — reproduce first, gather evidence at component boundaries, single hypothesis tested minimally, fix the root cause not the symptom
links: deep-resolve, test-driven-development, verification-before-completion
---

For any bug, failing test, or unexpected behaviour: find the root cause
before proposing fixes. Symptom patches are failure.

## Phase 1 — Reproduce and gather evidence
- Reproduce reliably: exact input, steps, environment. No reproduction,
  no fix — gather more data instead of guessing.
- Read the **full** error, stack trace and assertion, not the last line.
- Trace the data flow: log what enters and leaves each component
  boundary (values, config, state) until the first place reality diverges
  from expectation. That boundary owns the bug.
- For multi-component systems, instrument boundaries first; analyse
  evidence before theorising about any single component.

## Phase 2 — Compare against working
- Find a similar working case (other test, other input, older version)
  and diff the two paths precisely: what differs, exactly?

## Phase 3 — One hypothesis, tested minimally
- State it in writing: "X is the root cause because Y."
- Make the **smallest possible change** testing only that hypothesis —
  one variable at a time. Multiple simultaneous changes = no learning.

## Phase 4 — Fix root cause, verify
- Write a failing test case first (see test-driven-development), then
  the single fix. No bundled refactoring.
- Verify: symptom gone, that test passes, no other tests broken.
- **Three failed fixes → STOP.** Re-examine the architecture and
  assumptions (see deep-resolve skill); repeated failures are evidence
  the model of the system is wrong, not that you need fix #4.

Adapted from `systematic-debugging` in github.com/obra/superpowers
(MIT), condensed for Teachflow.
