---
name: Performance optimization
description: Performance optimization by measurement — baseline first, profile to find the real bottleneck, fix only that, re-measure, then guard against regression
links: systematic-debugging
---

Performance work without measurement is guessing, and guessing adds
complexity without improving what matters. Measure → identify → fix →
re-measure → guard. No evidence of a problem, no optimization.

## 1. Measure a baseline
- Same conditions before and after: real-ish data volume, warm caches
  noted, machine noted. Record the number you are trying to beat.
- Frontend: Lighthouse/web-vitals (targets: LCP ≤ 2.5s, INP ≤ 200ms,
  CLS ≤ 0.1). Backend: timings per endpoint/stage. CLI/agents:
  wall-clock per step.

## 2. Identify the actual bottleneck
- Profile, don't intuit: timers around stages, flame graphs/profilers,
  query logs. The hotspot is routinely not where people guessed.
- Check algorithm first: an O(n²) loop over growing data beats any
  micro-optimization; fix complexity before constants.
- Database smells: N+1 queries (fetch in a loop → batch/join),
  missing index on the filtered column, SELECT * when 2 columns used,
  counting rows client-side.

## 3. Fix only the bottleneck
- Smallest change addressing the measured hotspot. Caching only with
  measured repeats + a written invalidation plan.
- One fix at a time so the before/after number means something.

## 4. Verify and guard
- Re-measure identically; report before → after with conditions.
  No improvement or a regression elsewhere → revert, keep the lesson.
- Add a cheap guard where practical: a benchmark/regression test,
  a query-count assertion, a budget in CI — so it stays fixed.

Report: baseline, bottleneck evidence, fix, after-number, what you
deliberately did not optimize.

Adapted from `performance-optimization` in
github.com/addyosmani/agent-skills (MIT), condensed for Teachflow.
