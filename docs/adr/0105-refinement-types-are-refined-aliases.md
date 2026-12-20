---
status: accepted
date: 2026-12-20
log: D-2521
---

# Refinement types are refined aliases

A refinement type in Cheby is a type alias with a condition: `type Port = Int where p => p > 0 && p < 65_536`. The alias stays transparent, as every alias is (D-081). `Port` and `Int` are one type, and inference has no subtyping (D-235). What the condition adds is checks: a parameter of type `Port` is a `requires` clause of its function, a return type an `ensures` clause, a field part of the check at construction, and so on (D-2523). The spec defines a refined alias by this translation into contracts and wrappers (D-2528).

The type system and inference do not change, so `cheby check` stays as fast as it is, needs no solver, and the Lean model of the sequential core gets no new typing rule. The guarantee comes from two other places: checks that run in every build (D-2531), and `cheby verify`, which proves them and so removes them (D-2536). Dafny's subset types work the same way.

## Considered options

- Static refinement types in the Liquid style: `cheby check` proves every condition with a solver, and `{v: Int | v > 0}` is a subtype of `Int`. The strongest guarantee, but it puts subtyping into inference (D-235), a solver into every check (D-2344, D-2348), and an undecidable step into compile speed.
- Checked newtypes: a distinct type whose construction is checked and returns an `Option`. An opaque type with such a constructor already does this, so the feature would add little.

## Consequences

- Inference forgets an alias as soon as a value passes through an unannotated binding, so only types the program writes are checked. A refined alias is a promise at the places where it is written, not a property of the value.
- Function values and interfaces need their own rules, wrappers and checks at calls through an interface (D-2525, D-2526), because a refined alias inside a function type has no call by name to attach a `requires` clause to.
- `where` becomes a keyword (D-2522).
