---
status: accepted
date: 2026-12-20
log: D-2531
---

# Contracts are checked in every build

`requires` and `ensures` clauses, invariants and refined aliases are checked in every build: `cheby run`, `cheby build`, executables, `cheby test` and the REPL, with std's and dependencies' included. A violated one is a panic. A check that `cheby verify` proved is left out of the build. The build learns which ones from `cheby.proofs`, a file that `cheby verify` writes and the package commits (D-2536, D-2537).

ADR-0097 checked contracts only under test, because a condition such as "the list is sorted" costs O(n). That made a refined alias documentation that tests enforce: a program could hold `0` in a `Port` and run on. The user wanted refinements to stop bad values in programs, and a refined alias is a contract (D-2528), so contracts follow. Proofs pay for the cost: where `cheby verify` proves a check, the program does not run it.

The build never runs the solver. It reads the proof file, whose lines carry hashes of what was proved, so the same source builds to the same bytes on every machine (D-264). An edit makes its lines stale, and the checks come back until the next proof.

## Considered options

- Under test only, as ADR-0097 had it: programs pay nothing, and refinements stop nothing outside tests.
- Refined aliases in every build and contracts under test: refinements stop bad values, at the price of two rules for one feature.
- Checks that always run, with proofs saying only that they never fail: builds do not depend on proofs, and proved code still pays.
- A build that runs the solver, or reads the local cache of results: no committed file, at the price of slow builds that need the network, or of builds that differ between machines.

## Consequences

- An O(n) contract or a walk of a `List<Port>` costs O(n) on every call that has not been proved, and recursion on the tail of such a list becomes O(n²) (D-2524).
- A tail call out of a function with `ensures` to another function skips the check, so D-015 holds in programs (D-2533).
- A contract must not reach an external, which the compiler now checks from the call graph (D-2534).
- A wrong line in `cheby.proofs` removes a check. A dependency's file can only affect its own code (D-2538).
- A line's hash leaves out the solver's version, so a toolchain that pins a new Z3 keeps the proofs (D-2558). A change to how obligations are stated that changes what a proof means bumps an encoding version, which makes every line stale, and builds warn until the package is verified again.
- Supersedes ADR-0097.
