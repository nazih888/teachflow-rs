---
name: Fermi estimation and expected value
description: Fermi estimation and expected value — decompose big unknowns into estimable parts, get order-of-magnitude answers, decide with rough numbers and ranges
links: bayesian-reasoning, calibrated-confidence
---

When exact data is unavailable but a decision needs a number, estimate
like Fermi instead of guessing flat:

## Decompose
1. Restate the unknown quantity precisely ("cost to…", "people who…").
2. Break it into factors you can estimate within about 10× each:
   total × rate × share × price… Draw the multiplication tree.
3. Estimate each factor with a **range**, not a point: low / likely / high.
   Round aggressively — false precision hides error.
4. Multiply the likelies for the headline; multiply lows and highs for
   the honest range ("about 40,000 — plausibly 15,000 to 120,000").

## Sanity-anchor the result
- Compare against one known quantity ("bigger than the whole city's
  population? No → probably wrong").
- Check units and orders of magnitude digit by digit.

## For decisions: expected value
- EV = probability × (gain if right) − probability × (loss if wrong).
- Compare options by EV, not by best case. A 10% chance of 100 usually
  beats a certainty of 5 — and beats it the other way too when stakes flip.
- Name the dominant uncertainty: the factor whose range widens the answer
  most is where one more fact-check pays off (see decision-making skill).

## Report
Headline number + range + the 2-3 factor estimates behind it + biggest
uncertainty. Never present a Fermi result as measured fact.
