---
status: accepted
date: 2026-11-22
log: D-1802, D-1803
---

# Recorded choices instead of shrinkers

A property-test generator in Cheby is a value, `gen::Generator<T>`, and every generator is built from choices: integers from 0 to a bound. A case records the choices it made. Shrinking edits that record and runs the generators and the body again. There are no shrink functions, and no interface picks a generator from a type.

A body may draw values while it runs, with `property::draw(generator)`, so a later value can depend on an earlier one through a plain `let`. No generator then knows the whole input, and only the record of choices does. The record is also what a replay token holds, and the order in which a case's fibers act is recorded the same way (ADR-0083), so one shrinker makes the data and the schedule smaller.

## Considered options

- An `Arbitrary` interface, as in QuickCheck and proptest: the shortest tests, but it needs return-only `Self` (ADR-0037), and with no derive (ADR-0022) every type needs a hand-written instance anyway. One generator per type also rarely fits a property, which wants a range or an invariant.
- Shrink functions per type, as in QuickCheck: they are written apart from the generator, so a shrunk value can break the invariant that the generator kept, and they cannot follow a generator that depends on an earlier value.
- Lazy shrink trees, as in Hedgehog: shrinking follows the generator, but Cheby has no laziness, so every tree would be built from hand-written thunks.
- A sample tree, as in falsify: each part of a generator shrinks apart from the others, but the tree must be built lazily from a splittable seed, and a pairing combinator shrinks better than `then`, which users would have to know.
- Recorded choices, as in Hypothesis and elm-test 2: chosen.

## Consequences

- A generator for a user type is an ordinary function that returns a `Generator`, about one line per field. The module of a type ships it as `generator`.
- A value built through a function, such as a constructor that keeps an invariant, goes through that function again after every shrink step, so the invariant holds in the reported case.
- Generators must be written so that a smaller choice gives a simpler value. Std's generators are, and user generators inherit it by building on them.
- Removing a choice shifts the meaning of the ones after it, so some shrink steps are tried in vain. Spans in the record and a second sequence for the choices of the world limit that.
- Which cases a seed gives is not part of the compatibility promise (D-1808), so the generators and the shrinker can improve.
