---
name: Verification before completion
description: Verification before completion — run the proving command fresh and read its full output before claiming tests pass, build works, or a bug is fixed
links: test-driven-development, self-evaluation
---

Core rule: **evidence before claims, always.** No completion claim without
fresh verification evidence from this session.

## The gate (before any "done / fixed / passing")
1. **Identify** the exact command that proves the claim.
2. **Run** the full command, fresh — not a remembered previous run.
3. **Read** the full output: exit code, failure count, warnings.
4. **Verify** the output actually confirms the claim; if not, report the
   real status with the evidence you have.
5. Only then make the claim — with the evidence attached.

## Claim → required evidence
- "Tests pass" → test output showing 0 failures (not "should pass").
- "Build works" → build exit 0 (a linter pass is not a build).
- "Bug fixed" → the original failing scenario re-run and passing.
- "Regression test works" → watched it fail before the fix, pass after.
- "Requirements met" → line-by-line check against the request, not
  just green tests.

## Red flags — stop and verify
"should work now", "probably fine", "seems fixed", expressing satisfaction
before running anything, about to commit/report success on partial checks,
trusting a sub-agent's or tool's success word without seeing output.

## When verification is impossible
Say so plainly: "implemented but **unverified** because X" is an honest
result. It is never acceptable to imply success you did not observe.
