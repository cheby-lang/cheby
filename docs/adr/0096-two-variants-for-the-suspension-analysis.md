---
status: accepted
date: 2026-12-16
log: D-2281
---

# Two variants for the suspension analysis

On JS a function that can reach a suspension point is a generator, and every other function is plain JS (ADR-0005, ADR-0048). A function that calls one of its function parameters, or uses one of its dictionaries, may now be emitted twice: as a plain function and as a generator. A call takes the plain variant when every function and dictionary argument is known not to suspend: a closure written at the call whose body does not suspend, a named function that does not, a static dictionary whose functions do not, or a parameter of the caller inside the caller's own plain variant. Every other call takes the generator variant and is a suspension point of its caller. A function value that comes out of data or out of a `dyn` value stays conservative.

With one variant per function, a single closure that sends on a channel inside `list::each` makes `list::each` a generator for every caller in the program, then their callers. One dictionary whose function waits does the same to all generic code over its interface. Most of a real program would become generators, and the gain of ADR-0005 would be lost. With two variants the colour follows the values that are passed, not the names of the functions that take them.

## Considered options

- One variant per function: one body and one cache entry each, but the colour spreads through `std::list`, `std::map` and every generic helper.
- One variant, and release specialization to cut the spread: no new mechanism, but debug builds, which `cheby run` and `cheby test` use, stay coloured, and the budgets of specialization were tuned for native.
- Everything as generators: no analysis, and every call pays.

## Consequences

- A higher-order function may have two bodies in the output. Only the variants that a program reaches are emitted.
- The link step chooses the variant of each call, and a function's cache key holds its variant where it held whether the function suspends (D-258).
- Whether a call suspends depends on its arguments, so an edit that makes a closure suspend moves its call to the generator variant and may emit that variant for the first time.
- Koka compiles effect-polymorphic functions twice for the same reason.
