---
status: accepted
date: 2026-12-19
log: D-2496
---

# Capabilities are declared by package and granted by the root

A package's manifest lists the capabilities that its own code uses: `net-connect`, `net-listen`, `file-read`, `file-write`, `process`, `env` and `foreign`. A name that resolves to a gated function of the standard library, in a package without the capability, is a compile error. The root manifest grants each git package its set, and a build with a missing grant fails (D-2496 to D-2499).

The question to answer is which package of a build can reach the network, the files or other processes on its own, so that an update in which a dependency starts to do so cannot pass unseen (D-2468). The answer has to be in 1.0: a required declaration or grant cannot be added later without breaking packages (D-075).

The check is sound without tracking effects (D-016), because every use of the standard library is a name in the source. Cheby has no macros and no reflection, a constant cannot reach foreign code, and foreign code is a capability of its own. One hole is closed by a rule: a gated function never counts toward satisfying an interface (D-2504).

## Considered options

- **Declared by package, checked on names** (chosen). No signature changes, the check costs nothing at run time, and the manifest answers the question.
- **Capability values.** `main` receives a value, and `file::open`, `http::get` and the rest take one. It is the most precise: a function reaches only what it was handed. It rewrites the signatures of five modules and every program that uses them, and a token in every signature that reaches IO is the colouring that D-016 avoided.
- **Flags at run time**, as in Deno. They protect the user of a program, also from its own bugs, but hold for a process, so they do not say which dependency used the network. They can be added after 1.0.
- **A declaration that includes the dependencies' sets.** One manifest would tell a whole subtree, but a leaf that gains a capability would force a release of every package above it, and version selection could make a middle package's manifest false (D-2498).
- **Sets recorded in the lockfile and reported**, with no grant. Nothing to write, and no build ever fails (D-2499).

## Consequences

- A capability is coarse: `net-connect` means any host. Finer names can follow 1.0.
- A package without a capability can still call a dependency that has one, and can use a handle or a closure it was given. A manifest covers its own code, and `cheby capabilities` shows the sum over a build (D-2511).
- Only functions that acquire are gated, 36 of them today, so a library over handles declares nothing (D-2501, D-2502).
- `foreign` is no bound: a package with foreign code can do anything, whatever else it lists (D-2507).
- An update that grows a set stops every build that uses the package, until its root grants the new name (D-2510, D-2513).
- Tests and doc examples are exempt, since no build compiles a dependency's tests (D-2506).
