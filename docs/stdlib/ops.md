# `std::ops`

The operator interfaces (§8.7, D-169, D-2105). A type satisfies one of them when its module declares the function with the matching signature, with no declaration saying so (§8.2). Operators work without importing this module, because an operator is resolved through the operand type's module. Only naming an interface, in a bound or in `dyn`, needs `import std::ops` (D-169). Each interface names its parameters `a` and `b`, as the satisfying functions of the numeric modules do (D-2812).

```cheby
pub interface Add {
  fn add(a: Self, b: Self) -> Self
}

pub interface Sub {
  fn sub(a: Self, b: Self) -> Self
}

pub interface Mul {
  fn mul(a: Self, b: Self) -> Self
}

pub interface Div {
  fn div(a: Self, b: Self) -> Self
}

pub interface Rem {
  fn rem(a: Self, b: Self) -> Self
}

pub interface Neg {
  fn neg(a: Self) -> Self
}

pub interface Compare {
  fn compare(a: Self, b: Self) -> Order
    ensures result => result == order::reverse(Compare::compare(b, a))
}
```

A `compare` must order its type. The clause states the part of that which two values show: comparing `b` with `a` gives the reverse of comparing `a` with `b` (D-2578). A call through a bound, such as those that `list::sort`, `std::heap` and the sorted collections make, checks it, and a `compare` that breaks it is a panic with `postcondition failed`. An operator checks nothing. The types of std keep the law, and calls to their `compare` check nothing in any build (D-3040, D-3042). To drop the check for a type of your own, use it for the bound in a module that `[verify]` names and run `cheby verify` ([§13.14](../spec/13-tooling.md#1314-verification)).

That the order is transitive takes three values to show, so no clause says it: when `a` is not greater than `b` and `b` is not greater than `c`, `a` must not be greater than `c`. A `compare` that breaks this passes the check, and what a sort makes of such values is not specified.

| Interface | Operators                            | Built-in types that satisfy it                                                                               |
| --------- | ------------------------------------ | ------------------------------------------------------------------------------------------------------------ |
| `Add`     | `a + b`                              | the numeric types, `String` (D-067)                                                                          |
| `Sub`     | `a - b`                              | the numeric types                                                                                            |
| `Mul`     | `a * b`                              | the numeric types                                                                                            |
| `Div`     | `a / b`                              | the numeric types                                                                                            |
| `Rem`     | `a % b`                              | the numeric types                                                                                            |
| `Neg`     | `-a`                                 | the numeric types                                                                                            |
| `Compare` | `a < b`, `a <= b`, `a > b`, `a >= b` | the numeric types, `String`, `Bool`, `Order`, and `List` and tuples whose elements satisfy it (D-136, D-167) |

`==` and `!=` are built-in structural equality and are not interfaces (D-047). A `compare` that returns `Equal` for values that are not `==` is legal but is a program bug. Sorted collections treat such values as the same key (D-341).

`Show` is in the prelude, not in this module (D-112, §8.8).

_Example:_ a top-level function names `Compare` in a bound, and then uses `>` on its type parameter.

```cheby
import std::list
import std::ops::{Compare}

fn largest<T: Compare>(first: T, rest: List<T>) -> T {
  list::fold(rest, first, fn(best, x) {
    case {
      x > best => x
      _ => best
    }
  })
}

test "a bound names an operator interface" {
  assert largest(3, [7, 2]) == 7
  assert largest("pear", ["apple", "fig"]) == "pear"
}
```
