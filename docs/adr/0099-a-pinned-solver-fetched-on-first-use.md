---
status: accepted
date: 2026-12-16
log: D-2348
---

# A pinned solver, fetched on first use

`cheby verify` proves with an SMT solver that is not part of the `cheby` binary. The toolchain pins the solver's exact version and fetches it on first use. The solver runs with a fixed seed and a limit on steps, not on time.

Cheby ships as one binary that holds every tool (D-031). This is the first command that needs something else. The solvers that can do the work, Z3 and cvc5, are large C++ programs. Linked in, one of them would be a C++ build in every build and install of the toolchain, and would grow the binary for every user, though most runs of `cheby` never prove anything.

A proof must also be the same everywhere, as a build is (D-264). An SMT solver's answer can change with its version, its random seed and the time it is given. So the version is pinned, the seed is fixed, and the limit counts the solver's steps, which do not depend on the machine.

## Considered options

- A solver linked into `cheby`: one binary, and it works offline, at the cost above.
- An own decision procedure in Rust: no dependency and full control, but much work, weaker proofs, and a prover whose own soundness nobody has checked.
- Export to Lean or Why3: the least work in the compiler, and a second tool that users must install and learn.

## Consequences

- The first `cheby verify` on a machine needs the network, unless the solver was fetched before. Which solver, from where, and how the download is checked are open.
- A new toolchain may pin a new solver version, and a proof that passed may then reach the limit. The cache of results is keyed by the solver's version (D-2354).
- The solver is trusted. A bug in it can accept a wrong proof.
- `cheby self update` already fetches releases (D-2122), so fetching is not new to the toolchain.
