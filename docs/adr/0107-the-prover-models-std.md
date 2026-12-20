---
status: accepted
date: 2026-12-20
log: D-2544
---

# The prover models std

`cheby verify` gives the solver a model of part of std. The arithmetic functions it understands (D-2352) carry their overflow points, for the strict level, and the higher-order functions of `std::list`, `std::map`, `std::set`, `std::option` and `std::result` carry which values they pass to their closures (D-2544, D-2545). A differential test keeps each model equal to its kernel. Other std functions keep their contracts and are otherwise unknown, and the report lists the ones that a proof assumed.

Without the models, std would have to state its overflow conditions as `requires` clauses over a constant that depends on the target, which repeats the arithmetic and, now that contracts run in every build (D-2531), checks it twice. Code that passes a closure to `list::fold` could not be proved either, and would have to be rewritten as a recursive function for the prover (D-2350).

## Considered options

- Overflow conditions in std's signatures: visible in the documentation, but duplicated work on every call.
- D-2350's rule alone: no models to keep, but verified code looks different from ordinary code.

## Consequences

- Each modelled function has two definitions, the kernel and the model, and a test that compares them.
- A change to a modelled function changes its model in the same change.
- A proof that uses an assumed std function is only as good as the assumption, and the report says so.
