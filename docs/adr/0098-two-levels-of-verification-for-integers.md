---
status: accepted
date: 2026-12-16
log: D-2347
---

# Two levels of verification for integers

`cheby verify` has two levels. At the first, `Int` is the mathematical integers, and integer overflow is not something the proof must rule out. At the strict level, overflow is proved impossible against the bound of a chosen target: 2⁶³ on native and 2⁵³ on JS (D-025, D-037).

Overflow is a panic in Cheby, and `cheby verify` exists to prove that no panic is reachable (D-2345). But nearly every sum or product of inputs can overflow unless the inputs are bounded, so a single level that includes overflow asks for a bound in the `requires` of almost every function that computes. Few would adopt it, and the other panics, division by zero, a failed `let assert`, a violated contract, would stay unproved with it.

## Considered options

- Always, against the JS bound: one claim that is true on both targets, and the burden above on all code.
- Always, per target: native code is not held to 2⁵³, but a proof for one target says nothing about the other, and the burden stays.

## Consequences

- "Verified" at the first level still allows the panic `integer overflow`. Reports and documentation must name the level.
- The first level's proofs do not depend on the target. The strict level's do.
- How the standard library states its overflow conditions for the strict level is open. D-2341 left them out of `requires`.
- Dafny's `int` is unbounded, as the first level's is.
