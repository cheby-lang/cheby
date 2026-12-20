---
status: superseded by ADR-0106
date: 2026-12-16
log: D-2330
---

# Contracts are checked only under test

A function's `requires` and `ensures` clauses and a type's invariant are evaluated under `cheby test` and in the REPL, where a violated one is a panic. `cheby run`, `cheby build` and an executable never evaluate them. A contract is a specification that tests and `cheby verify` hold the code to, not a part of the program's behaviour.

Every other check in Cheby runs in every build. `assert` is never removed, overflow always panics, and the two profiles behave alike. A contract is the first check that a program does not make. The reason is what a contract may say: a condition such as "the list is sorted" costs O(n), and on a function that takes O(log n) it would change the cost of every call. Checked always, `requires` would also be a panic on a bad argument, which the standard library avoids (D-297).

A `requires` clause is checked at the call, by the caller, so the standard library and dependencies are compiled once for run and test (D-2331). An `ensures` clause is checked in the package that declares the function (D-2332). A function that calls itself in tail position checks `ensures` once, when the outermost call returns, so recursion written as a loop keeps constant stack (D-2333).

## Considered options

- Always, as `assert` is: one behaviour in every build, but an O(n) condition on every call, a rule for `ensures` against guaranteed tail calls in programs too, and a panic on a bad argument.
- Never, with contracts read only by `cheby verify` and the documentation: no run-time meaning at all, but no value before the verifier exists, and clauses nobody has proved can rot.
- `requires` always and `ensures` under test: callers are guarded everywhere, at the price of two rules for one feature.

## Consequences

- A program can run on after a contract is violated. What stops it is a test that reaches the violation, or a proof.
- A test run differs from a program in the checks it makes. A contract must therefore be effect-free, which is checked while it runs (D-2334).
- Under test, a function with `ensures` that tail-calls another function, or a function value, uses stack for that call. Only self tail calls keep the guarantee of D-015 there.
- A call through a function value is not checked against `requires`.
- Contracts are type-checked in every build and are part of the interface, so they cannot go stale silently (D-2340).
