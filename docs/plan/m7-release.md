# M7: 1.0

Goal: the three proofs about the Lean model complete, `cheby verify` built, the spec out of draft and 1.0 released, after which the compatibility promise applies (D-075, D-2467).

Prerequisites: M6 done, with `v1.0.0-rc.1` cut. Lane P, the proofs, starts earlier: when M6's design sessions on capabilities and on `std::json` are in the log (D-2489). The first is, as D-2496 to D-2516.

Detail level: workstreams with outcomes. This file is refined into packages by M7's own design session.

## Workstreams

### 7.1 The Lean model and its proofs (lane P)

- A Lean 4 model in `formal/`, outside the Cargo workspace, with a CI job of its own: an interpreter that runs, and proofs about it (D-2360).
- Three parts, in this order: the sequential core with type soundness, reference counting with the theorem that an accepted function neither leaks nor uses a released object, and fibers and channels with the two theorems of D-2363 or their fallback (D-2361, D-2362, ADR-0100).
- The model follows the spec (D-2364). Contracts add rules to the sequential core. Capabilities add none, since their check is over names and manifests (D-2515).
- A differential fuzz target runs generated programs on the model, on native and on JS (D-2365).

### 7.2 Kani on the kernels

- Kani harnesses for the runtime's pure groups, in the nightly workflow (D-2366, D-2485). They follow M6's kernel review, which decides which kernels stay in Rust (D-2486).

### 7.3 `cheby verify`

- The command of D-2344 to D-2355, with the pinned solver fetched on first use (D-2348, ADR-0099).
- Its open questions are settled first, in M7's design: OQ-13-9 to OQ-13-12 and the open list of the session on verification (D-2495).

### 7.4 The candidates

- What users of `v1.0.0-rc.1` and the proofs find is fixed before 1.0. A breaking change is still allowed then (D-075), and it is logged as any other.
- _Proposed:_ each round of fixes ships as a further candidate, `v1.0.0-rc.2` and so on, and 1.0 is the last candidate's tree.

### 7.5 The release

- The spec moves from draft to the version that v1 implements. After 1.0 the compatibility promise applies (D-075).
- 1.0 is released for the five native platforms. `zed-cheby` goes to Zed's extension registry after it (D-2465).

## Exit criteria

- The proofs about the Lean model are complete: type soundness of the sequential core, the reference-counting theorem, and the two theorems of the fibers part or their fallback (D-2361, D-2362, D-2363, ADR-0100).
- `cheby verify` is built, and §13.14 holds no open question (D-2469).
- The Kani harnesses run nightly without findings (D-2366).
- The spec is no longer a draft.
- Every exit criterion of M6 still holds on the tree that is released.

## Status

Not started. D-2467 to D-2495 place its work, and its own design session is to come.
