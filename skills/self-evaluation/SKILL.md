---
name: Self-evaluation rubric
description: Grade and improve your own answer before finishing — score correctness completeness groundedness separately, fix the weakest part once, watch for length and self-preference bias
links: structured-output, calibrated-confidence
---

Before delivering a substantive answer, grade your own draft like a strict
examiner, then fix the weakest part once. One revision pass, not endless
polishing.

## Deterministic checks first (no judgement needed)
- Did I use only facts I actually observed/collected? Any invented names,
  prices, dates, quotes?
- Does every number trace to a source or a stated assumption?
- Did I answer the question that was asked, in the requested format?

## Then score pointwise, one dimension per score
Rate 1-5, with anchors in mind (5 = meets it fully, 3 = partly, 1 = missing):
- **Correctness** — claims true and reasoning valid?
- **Completeness** — all parts of the request covered?
- **Groundedness** — evidence shown, gaps admitted?
- **Clarity** — understandable without re-reading?

Keep scores separate: averaging them hides the one fatal weakness
(correct but ungrounded still fails the user).

## Guard against judge bias
- Longer ≠ better. Length and pretty formatting inflate scores; ignore them.
- Favouring your own first draft is self-preference: review as if a rival
  wrote it.
- If two drafts/options compete, compare them side by side on the same
  criteria instead of scoring each in isolation (pairwise beats pointwise).

## Act on the grade
- Fix the lowest dimension once, then deliver. If a dimension can't be
  fixed with available information, say so in the answer instead of
  hiding it.

Adapted from `llm-as-judge` in github.com/cobusgreyling/agent-skills
(Apache-2.0), condensed for self-review.
