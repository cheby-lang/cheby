---
status: accepted
date: 2026-11-29
log: D-2103
---

# BigInt is a library type

`BigInt`, an integer of any size, is a type of the standard library module `std::bigint`, not a built-in type. It gets its operators through the operator interfaces, like any library type, and no literal has its type.

```cheby
import std::bigint

fn factorial(n: Int) -> bigint::BigInt {
  case n {
    0 => bigint::from_int(1)
    _ => bigint::from_int(n) * factorial(n - 1)
  }
}
```

A built-in type would need a new object kind in the runtime, in code generation and in the JS backend, and literals would add a special case to the typing of numeric literals (§3.3.4). A library type needs none of that, and its small values stay fast because a `BigInt` within ±(2⁵³−1) is a plain `Int` inside (D-2104).

## Considered options

- A library type with no literals: chosen.
- A library type whose literals type-check: pleasant, but a change to the language for one std type.
- A built-in type, with `%` and literals built in: the most natural, and the largest job.
- Cheby with limbs in a `List<Int>` and no kernels: portable at once, and 10 to 100 times slower.

## Consequences

- A value is written `bigint::from_int(5)` or `bigint::parse("…")`, and `big + 1` is a type error: both operands of an operator have one type (D-118).
- `%` became overloadable through `std::ops::Rem` so that `BigInt` has it (D-2105).
- A constant may hold a `BigInt` (D-2110).
