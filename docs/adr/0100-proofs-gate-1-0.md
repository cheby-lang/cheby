---
status: accepted
date: 2026-12-16
log: D-2362
---

# Proofs gate 1.0

1.0 is not released before three proofs about a Lean 4 model of the language are complete (D-2360, D-2361): type soundness of the sequential core; that a function the MIR validator's ownership rule accepts neither leaks nor uses a released object; and, for fibers and channels, the two theorems of D-2363, target agreement and soundness under any schedule.

After 1.0 the language only grows (D-075). An unsound rule found later cannot be repaired by changing the rule, because code that relies on it must keep compiling and keep its meaning. Before 1.0 the same finding is a decision-log entry and an edit. The three parts are the promises a user cannot check from outside: that a well-typed program does not go wrong, that memory is managed without a collector, and that a result that does not depend on scheduling is the same on every target.

The recommendation was to gate only the sequential core, where a hole would be permanent, and to start the other two parts before 1.0 without waiting for them. The user chose to gate all three.

## Considered options

- Only the sequential core gates: the gate sits where a hole cannot be repaired, and the two largest proofs cannot hold up the release.
- Nothing gates: no risk to the date, and a soundness hole can be found after it can no longer be fixed.

## Consequences

- The release date depends on proofs. The reference-counting proof is about the MIR, which optimisation work still changes, so each change to counting, borrowing, reuse or unwinding needs its proof before 1.0.
- The fibers part has a stated goal and a fallback: if target agreement proves false as stated, the gate falls back to soundness under any schedule, and the failure is settled in the log (D-2363). The statement of target agreement has not been checked against timers and cancellation in detail.
- Contracts add rules to the sequential core (D-2328 to D-2343), so its proof must cover them.
- Who keeps the proofs when a decision changes the language, and whether a language change may land before its proof, are open.
- The proofs are about the model. The model follows the spec (D-2364), and a fuzz target compares it with both back ends (D-2365), but nothing proves that the compiler implements the model.
