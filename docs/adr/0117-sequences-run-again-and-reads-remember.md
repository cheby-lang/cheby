---
status: accepted
date: 2027-01-01
log: D-3278, D-3280
---

# Sequences run again, and reads remember

`std::seq` has a lazy `Seq<T>` beside the eager `List<T>`. A sequence is a recipe: using it twice runs its callbacks twice. The exception is a sequence made from reads with `seq::from_reads`, such as the lines of a file, which keeps each element it has read for whoever still holds it. `seq::remember(s)` gives any other sequence the same memory.

A read cannot be repeated, so a stream without memory would go on where its first use stopped, and a second `fold` over the lines of a file would be empty. Everything else can be computed again, and remembering it has a price that the code does not show. We built a prototype in which every stage remembered. A pipeline that nothing else held could still run as one fold, close to the speed of `list::`. Once a second use held it, each element went through a cell per stage and took about three to seven times as long as `list::`. On JS, where ordinary values are not counted (D-100), nothing knows whether a sequence is held, so every pipeline paid.

With memory only where it is asked for or needed, every pipeline is one fold over its source on both targets.

## Considered options

- Memory in every stage, as in Haskell and Clojure. Callbacks run at most once, but a second use far away changes the speed of the first, and JS would have to count sequences as it counts handles.
- No memory at all. The simplest, but the second use of a stream is silently short.
- Single use, as Rust's iterators. Cheby has no ownership types, so a second use could only panic.
- No sequence type, as ADR-0072 had it. `try_fold` stops early in one collection, but has no form for infinite sequences or for streams.

## Consequences

- A callback that prints or costs much does so on each use. The page says so and names `seq::to_list` and `seq::remember`.
- A remembering sequence holds a cell that is filled once, the one mutable object of `std` besides its handles. No program can see it change, so ADR-0007 stands.
- Whoever holds the start of a remembering sequence holds every element read since. A binding lets go at its last use (ADR-0036), so a fold over a stream keeps nothing.
- After 1.0 which sequences remember cannot change (D-075), since it decides how often a callback runs.
