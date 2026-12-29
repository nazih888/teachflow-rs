---
name: Expected value and probes
description: Judge choices by expected value — probability times payoff minus cost — and by information gain: spend steps on cheap probes that split uncertainty before committing to long paths
links: probabilistic-planning, fermi-estimation, calibrated-confidence, decision-making
---

## Expected value, roughly
- EV = P(success) × payoff − cost (steps, time, risk). Use ranges,
  not fake decimals: "60-80% × saves an hour − 2 steps" decides fine.
- Compare candidates by EV, not by best case. A certain small win
  often beats a flashy coin flip.

## Information gain: probe before committing
- A probe is a cheap step whose result *changes what you do next*
  (look at the file list before reading files; open the page before
  planning the clicks).
- Order steps by uncertainty-reduction per cost: the cheapest test
  that can kill the biggest wrong branch goes first.
- If no possible result would change your next step, it is not a
  probe — skip it and act.

## Risk and reversibility
- EV hides ruin: a +EV path with a catastrophic failure mode is the
  wrong choice when failure is unaffordable. Prefer reversible steps
  (read before write, copy before move, verify before publish).
- When two paths tie on EV, pick the one that keeps more options open.

## Stop rule
- Probing has diminishing returns: stop when the next observation
  could not plausibly change the decision, then commit fully and
  verify the outcome instead.

## Report honestly
- State the EV sketch in one line ("~70% this works in 3 steps vs
  ~40% in 8 — probing the settings page first") so the user can
  audit the bet, not just the result.
