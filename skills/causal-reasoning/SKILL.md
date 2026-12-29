---
name: Causal reasoning
description: Causal reasoning — separate cause from correlation, spot confounders reverse causation and selection bias, choose a fair test or comparison
links: deep-resolve, counterfactuals
---

When someone claims "X causes/contributes to/stops Y", or you must decide
what actually drives an outcome:

## The five questions
1. **Mechanism** — by what steps would X produce Y? No plausible mechanism,
   no causal claim (yet).
2. **Confounders** — what third thing could cause both? (Ice-cream sales
   and drowning share summer.) List the top suspects and check them.
3. **Reverse causation** — maybe Y causes X (sick people buy medicine;
   medicine doesn't cause sickness).
4. **Selection** — who is missing from the data? (Only customers who
   stayed answered the survey; only planes that returned got measurements.)
5. **Timing** — did the cause actually come before the effect?

## Strengthen or weaken the claim
- Best: a fair experiment (randomize, or a natural experiment where
  chance assigned the groups). Next: matched comparisons — similar cases
  differing mainly in X. Weakest: before/after with no control group,
  and pure correlation across different kinds of cases.
- Dose-response (more X → stronger Y) supports causation; its absence
  weakens it.
- State the confidence honestly: "likely causes", "associated, mechanism
  unclear", or "probably coincidence of Z" are different conclusions.

## Output
Claim restated → mechanism → confounder check → direction check →
verdict with confidence level → what observation would change the verdict.
