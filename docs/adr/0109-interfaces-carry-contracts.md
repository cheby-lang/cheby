---
status: accepted
date: 2026-12-20
log: D-2573
---

# Interfaces carry contracts, checked in their dictionary entries

An interface function may carry `requires` and `ensures` clauses, and its parameters have names so that the clauses can refer to them (D-2572, D-2573). A call through a bound or a `dyn` value checks them. The check sits in the dictionary entry that is built where a type meets the interface, and a pair that `cheby verify` proved gets the type's function itself (D-2576).

```cheby
pub interface Compare {
  fn compare(a: Self, b: Self) -> Order
    ensures order => order == order::reverse(Compare::compare(b, a))
}
```

Satisfaction is structural (D-020): a type satisfies `Compare` by having a `compare` in its module, which may never have seen the interface. So the interface cannot make the type's function check anything. Only the place where the two meet knows both, and that is where Cheby builds the dictionary for a bound (D-046). A generic function is compiled once (D-021), so a check at its call could not know the type, and `list::sort` over `Int` would pay for `Compare`'s law forever. In the entry, a proved pair pays nothing, and std ships the proofs of its own types (D-2579).

A law like `Compare`'s calls the interface again. A clause's call on `Self` reaches the type's function directly, so it is checked only by that function's own contract, and while a check runs, the checks it makes check nothing further (D-2575).

## Considered options

- No clauses on interfaces before 1.0: nothing to build, and adding them later breaks no correct program, but the laws stay prose.
- Clauses checked at the call, as refined aliases were (D-2526): simpler, and the cost can never be proved away.
- Names on interface parameters left optional: no migration, and two forms.

## Consequences

- Every interface of std, the examples and the tests names its parameters (F17).
- An unproved user type in a sorted container costs two calls of its `compare` for each comparison.
- A dictionary entry of a checked pair is a wrapper, and a second entry without the result's checks serves tail calls.
- A type whose function reaches foreign code, such as a `compare` written in C, keeps compiling where it meets the interface. The clause that would reach the foreign code is left out for that type, and `cheby verify` lists the pair as unchecked (D-2574).
- `cheby verify` gains an obligation for each pair where a verified module meets an interface (D-2577).
