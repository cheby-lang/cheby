---
status: accepted
date: 2026-12-16
log: D-2253, D-2254
---

# A JS build is a program

`cheby build --target js` builds one `main`, as a native build does. JS code cannot import a Cheby function. It reaches Cheby in two ways only: a function that Cheby passed to foreign code, whose call starts a detached fiber (D-191), and `run(options)`, which `program.mjs` exports. `run` starts the program and returns a `Promise` of its exit status, and its options replace the program's standard streams, arguments and environment. `main.mjs` calls it with none.

An exported Cheby function would need a JS form of ADTs, records and lists in both directions, a fiber for each call, a `Promise` for a function that suspends, and handle counts that cross the boundary. All of it would fall under the compatibility promise (ADR-0025) before anyone has used the target. The representation of values on JS stays unspecified instead (§12.3.3).

## Considered options

- Exported functions with converted values: lets an existing JS application adopt Cheby piece by piece, at the price of a second, frozen view of every data type.
- No function at all, only `main.mjs`: nothing to freeze, but a page that shows a program's output, and the browser smoke test, would have to patch `console`, and nobody would learn the exit status.

## Consequences

- Cheby is the top of a JS application. A page's JS is foreign code under it, reached through `@external(js, …)`.
- A program that lives on events keeps `main` waiting, because the program ends when `main` returns, as on native (D-2272).
- `run` is the one JS-facing function under the compatibility promise. Exports for JS code are an idea in `docs/plan/feature-ideas.md`.
