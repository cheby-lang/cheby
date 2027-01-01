# 3. Types

Cheby is statically typed (D-011). Every expression has a type known at compile time. User-defined data types are nominal algebraic data types ([chapter 4](04-declarations.md)). Interfaces are structural ([chapter 8](08-interfaces.md)).

## 3.1 Type syntax

```ebnf
type        = path_type
            | tuple_type
            | fn_type
            | dyn_type
            | "Self" ;                                  (* only inside interface_decl *)
path_type   = [ LOWER "::" ] UPPER [ type_args ] ;   (* Int, List<T>, map::Map<K, V> *)
type_args   = "<" type { "," type } [ "," ] ">" ;
tuple_type  = "(" type "," type { "," type } [ "," ] ")" ;
fn_type     = "fn" "(" [ type { "," type } [ "," ] ] ")" [ "->" type ] ;
dyn_type    = "dyn" interface_ref ;                  (* interface_ref: §8.1 *)
```

- A `path_type` names a type in scope, either unqualified or through an imported module (`map::Map<K, V>`) ([chapter 7](07-modules-and-packages.md)).
- Type arguments use angle brackets (D-049).
- In `fn_type`, a missing `-> type` means `-> Nil` (D-083).
- `dyn I` is the runtime-value form of an interface ([§8.6](08-interfaces.md#86-dyn-values)).
- There is no parenthesized type. `(T)` is a tuple type with one element, which is a compile error ([§3.7](#37-tuples), D-436).

## 3.2 Built-in types

These types are known to the compiler. The ones marked _prelude_ are in scope in every module without an import (D-112, [§7.6](07-modules-and-packages.md#76-prelude)).

| Type                                | Kind                                       | Prelude                     | Defined in                            |
| ----------------------------------- | ------------------------------------------ | --------------------------- | ------------------------------------- |
| `Int`                               | 64-bit signed integer                      | yes                         | [§3.3](#33-numeric-types)             |
| `Float`                             | IEEE 754 binary64                          | yes                         | [§3.3](#33-numeric-types)             |
| `I8 I16 I32 I64 U8 U16 U32 U64 F32` | sized numbers                              | yes                         | [§3.3](#33-numeric-types)             |
| `Bool`                              | `True \| False`                            | yes                         | [§3.4](#34-bool)                      |
| `String`                            | immutable Unicode text                     | yes                         | [§3.5](#35-string)                    |
| `Nil`                               | the unit type, with the single value `Nil` | yes                         | [§3.6](#36-nil)                       |
| `List<T>`                           | persistent vector                          | yes                         | [§3.8](#38-list-map-and-set)          |
| `Result<T, E>`                      | `Ok(T) \| Err(E)`                          | yes                         | [chapter 11](11-errors-and-panics.md) |
| `Option<T>`                         | `Some(T) \| None`                          | yes                         | [chapter 11](11-errors-and-panics.md) |
| `Order`                             | `Less \| Equal \| Greater`                 | yes                         | [§3.14](#314-ordering)                |
| `(A, B, …)`                         | tuples                                     | syntax                      | [§3.7](#37-tuples)                    |
| `fn(A) -> B`                        | functions                                  | syntax                      | [§3.9](#39-function-types)            |
| `Never`                             | the empty type                             | yes                         | [§3.10](#310-never)                   |
| `Map<K, V>`, `Set<T>`               | persistent hash map and set                | no (`std::map`, `std::set`) | [§3.8](#38-list-map-and-set)          |
| `Bytes`                             | immutable byte sequence                    | no (`std::bytes`)           | [§3.5](#35-string)                    |

`Never` is in the prelude (D-131), because it is a writable return type ([§3.10](#310-never)).

The handles of the concurrency modules are not built-in types. `Sender<T>` and `Receiver<T>` are ordinary types of `std::channel`, `Fiber<T>` and `Scope` of `std::fiber`, and `Selector<E>` of `std::selector`, each declared without a body, so they are external types ([§12.5.3](12-targets-and-ffi.md#1253-external-types)) with drop functions ([§9.5](09-memory-model.md#95-handles-and-drop-functions)) (D-647). The handles of tier 3 are external types in the same way: `File` of `std::file`, `Listener` and `Connection` of `std::net`, and `Child`, `Reader` and `Writer` of `std::process` (D-982, D-1919). So is `Hasher` of `std::digest` (D-2133).

`Map`, `Set` and `Bytes` are known to the compiler like the prelude types, but they are not in the prelude (D-112, D-481). Each is named through its home module, `std::map`, `std::set` or `std::bytes`: `map::Map<K, V>` after `import std::map`, or `Map<K, V>` after `import std::map::{Map}`. Inside its home module the type is in scope unqualified ([§7.6](07-modules-and-packages.md#76-prelude)).

## 3.3 Numeric types

### 3.3.1 Int

`Int` is a signed 64-bit integer (D-105). All arithmetic on `Int` is checked: a result that does not fit panics (D-025). Intentional wrapping uses explicit functions in `std::int`, such as `int::wrapping_add` (D-025). Arithmetic that reports overflow as a value uses the `checked_*` functions, such as `int::checked_add`, which return `Result<T, Nil>` (D-309).

On the JS target, `Int` is a JS number, and every operation panics if its result leaves the safe-integer range −(2⁵³−1)…2⁵³−1 (D-037). A program therefore panics at the same points or earlier on JS, but never computes a different result ([§12.4](12-targets-and-ffi.md#124-semantic-differences-between-targets)).

Integer division `/` truncates toward zero, and `%` is the remainder with the sign of the dividend (D-069, D-092). Division or remainder by zero panics (D-069). `Int` division of the minimum value by `-1` overflows and panics.

### 3.3.2 Float

`Float` is an IEEE 754 binary64 number (D-105). Arithmetic follows IEEE 754 with round-to-nearest-even, so it can produce infinities and NaN and never panics (D-069).

Equality on `Float` is **not** IEEE equality (D-069):

- `==` is reflexive: every NaN equals every other NaN, including itself.
- `-0.0 == 0.0`.
- Equal floats hash the same, so all NaNs hash alike and both zeros hash alike.

This keeps structural equality and hashing consistent for `Map`/`Set` keys and for records that contain floats ([§3.13](#313-equality-hashing-and-debug-printing)).

### 3.3.3 Sized numeric types

The sized types exist for FFI and binary data (D-105):

| Type                   | Values                                         |
| ---------------------- | ---------------------------------------------- |
| `I8` `I16` `I32` `I64` | two's-complement signed integers of that width |
| `U8` `U16` `U32` `U64` | unsigned integers of that width                |
| `F32`                  | IEEE 754 binary32                              |

Sized integers follow the same checked-overflow rules as `Int` at their own width (D-025). `F32` follows the same equality rules as `Float`.

Sized types behave identically on every target (D-106). In particular, `I64` and `U64` are exact on JS, where they are represented as `BigInt` ([§12.4](12-targets-and-ffi.md#124-semantic-differences-between-targets)).

`Int` and `I64` are distinct types (D-106), and there is no `F64` because `Float` is already binary64 (D-106).

Each numeric type has a lower-case module in the standard library with its conversions and helpers: `std::int`, `std::float`, `std::i8`, …, `std::u64`, `std::f32` (D-105).

### 3.3.4 Numeric literals

A numeric literal has no type of its own. Its type is taken from the expected type in context (D-084):

- An integer literal may have any integer type. If the context does not fix one, it is `Int`.
- A float literal may have type `Float` or `F32`. If the context does not fix one, it is `Float`.
- Defaulting happens only after the whole function body has been inferred (D-133). A constraint that appears later in the body still fixes the literal's type, so `let x = 1` followed by a use of `x` as a `U8` makes `x` a `U8`. Operators and interface calls are resolved after defaulting ([§3.12.4](#3124-order-of-inference)).
- An integer literal is never implicitly a float, and a float literal is never an integer.
- A literal whose value does not fit its type is a compile error (D-084), for example `let b: U8 = 256`. On the JS target, an `Int` literal outside the safe-integer range is also a compile error. A constant's initializer is exempt from this JS check, because it runs at compile time, and the value it produces is checked instead ([§4.5](04-declarations.md#45-constants)) (D-511).
- A float literal fits its type when it rounds to a finite value of that type (D-496). A `Float` literal must be finite as a 64-bit float. An `F32` literal must be smaller in magnitude than the largest finite `F32` plus half a unit in the last place, so `3.4028235e38` is the largest `F32` literal, and the midpoint above it rounds to infinity and is an error.
- A float literal's value is its decimal text rounded once, directly to the nearest value of its type (D-569). An `F32` literal is never rounded to a `Float` first, because rounding twice can land one unit in the last place away. A literal therefore has the same value as `float::parse` or `f32::parse` of its text (D-313). For example, `1.00000005960464477539062500001` as an `F32` is `1.0000001`, not `1.0`, and `3.4028235677973366e38`, just below the midpoint, is the largest finite `F32`. An `F32` literal is an error exactly when this value is infinite.

```cheby
let a = 10          // Int
let b: U8 = 255     // U8
let c: F32 = 1.5    // F32
let d = 1.5e3       // Float
```

### 3.3.5 Conversions

There are no implicit numeric conversions (D-047). Explicit conversions are functions in the numeric modules (D-085). Every pair of numeric types has one, named `target::from_source`, such as `int::from_u32` or `u8::from_int` (D-308):

- A **widening** conversion, where every source value fits the target type, returns the target type directly, for example `i64::from_i32(x)`.
- A **narrowing** conversion returns `Result<T, Nil>`, for example `u8::from_int(x) -> Result<U8, Nil>` (D-132).
- `Float → Int` has explicit rounding functions such as `float::truncate` and `float::round`. They return `Result<Int, Nil>`, with `Err(Nil)` for NaN, infinities and values out of `Int`'s range (D-132). `float::round` rounds halfway cases away from zero, so `2.5` becomes `3` and `-2.5` becomes `-3`, on every target (D-314).
- `Int ↔ I64` is a narrowing conversion in the `I64 → Int` direction, because it can fail on JS (ADR-0030).

### 3.3.6 Text of floats

`show` for `Float` and `F32`, and therefore `{x}` interpolation, produces the same text on every target (D-203):

- A finite value is written as the shortest decimal that reads back as the same value of that type. For `F32` this is judged at `F32` precision, so `0.1` as an `F32` shows as `0.1`, not `0.10000000149011612` (D-228).
- The text always contains a `.` or an exponent, so a float never looks like an integer: `2.0`, `0.1`, `-2.25`.
- Very large and very small magnitudes use an exponent, written like a float literal ([§2.5.2](02-lexical-structure.md#252-float-literals)): `1.0e21`, `1.0e-7`.
- The special values are written `NaN`, `inf`, `-inf` and `-0.0` (D-219).

`float::parse` reads back every text that `show` produces as the same value (D-313).

_Note:_ on JS, the compiler cannot use `String(x)` directly, because `String(2.0)` is `"2"`. The exact thresholds for switching to an exponent are fixed in the standard-library spec for `std::float` (D-204).

## 3.4 Bool

`Bool` is an ordinary built-in ADT with the constructors `True` and `False` (D-065). It is matched with `case` like any other ADT. There is no truthiness: only `Bool` values may be used where a condition is expected. The logical operators are defined in [§5.4](05-expressions.md#54-operators).

## 3.5 String

`String` is immutable Unicode text (D-038):

- A string is a sequence of Unicode scalar values.
- There is no integer indexing and no O(1) access by position. Strings are processed through `std::string`, or through explicit byte views.
- Every length, position and count in `std::string` is in code points (Unicode scalar values). Grapheme clusters are available only through separate functions, `string::to_graphemes` and `string::grapheme_length` (D-302, ADR-0050).
- Converting a string to bytes always produces UTF-8, on every target.
- Strings are concatenated with `+` ([§5.4.3](05-expressions.md#543-overloaded-arithmetic)) (D-067).

The representation is UTF-8 on native targets and a JS string on JS (D-038). Because the API has no positional indexing, the two representations are not observable.

`Bytes` (in `std::bytes`) is an immutable sequence of bytes (D-095). There is no separate builder type. `bytes::append` and the `bytes::push_*` functions update their first argument in place when it is uniquely referenced, as `List` does ([§9.3](09-memory-model.md#93-reuse)) (D-316). Multi-byte integers are read and written with functions that name their byte order, such as `bytes::read_u32_le` and `bytes::push_u16_be` (D-334).

## 3.6 Nil

`Nil` is the unit type. It has exactly one value, also written `Nil` (D-065). A function whose return type is omitted returns `Nil` (D-083). A block whose last statement is not an expression, or that is empty, has the value `Nil` ([§5.1](05-expressions.md#51-blocks-and-statements)).

`()` is not a type or a value.

## 3.7 Tuples

A tuple groups a fixed number of values of possibly different types (D-076). The type is written `(A, B)`, `(A, B, C)` and so on, and values are written the same way with expressions ([§5.12](05-expressions.md#512-tuples)). Tuple elements are read only with a tuple pattern ([§6.5](06-patterns.md#65-tuple-patterns)) in `let`, `case`, `use` binders or the parameters of closures and local functions. There is no positional access such as `pair.0` (D-241), so a tuple is taken apart where it is used and its parts get names.

```cheby
let (name, age) = person
list::map(pairs, fn((key, value)) { key + "=" + value })
```

A written type that contains a tuple with a tuple element, such as `((Int, Int), Bool)`, or a tuple with four or more elements, is a warning that suggests a named type instead ([§13.8](13-tooling.md#138-diagnostics-and-warnings)) (D-243). The warning is reported once per written type, on the outermost tuple that has such a shape, so `(((A, B), C), D)` warns once (D-440).

A tuple has at least two elements. `(x)` is a parenthesized expression, and there is no one-element tuple. Types have no parentheses for grouping, so the type `(T)` is a one-element tuple and a compile error, like `()` and `(T,)` (D-436).

## 3.8 List, Map and Set

`List<T>` is the built-in sequence type. It is a persistent, immutable RRB-tree vector (D-039), not a linked list. All elements have the same type `T`.

| Operation                 | Cost (required, D-300)                                                |
| ------------------------- | --------------------------------------------------------------------- |
| index, update at index    | O(log n), effectively constant                                        |
| append at either end      | O(log n), amortized O(1) when unique                                  |
| concatenate, slice        | O(log n)                                                              |
| `[first, ..rest]` pattern | O(log n), effectively constant; `rest` is a slice view (D-053, D-893) |

On JS these costs hold amortized, and so do those of `Map` and `Set`: a version that is changed or read after a newer one was made from it may be built again first (D-2291, D-2292).

List literals and patterns are defined in [§5.13](05-expressions.md#513-list-literals) and [§6.6](06-patterns.md#66-list-patterns).

`Map<K, V>` and `Set<T>` are persistent hash array mapped tries in `std::map` and `std::set` (D-039). Keys are compared with structural `==` and hashed with the built-in structural hash ([§3.13](#313-equality-hashing-and-debug-printing)). Iteration order depends on a per-process random seed and changes between runs (D-093). Inside a case of a property the seed belongs to the case, so the order is the same when the case runs again ([§10.12](10-concurrency.md#1012-cases-of-a-property)) (D-1815). Two maps or sets are `==` when they contain the same entries, regardless of order (D-093).

The standard library also provides these collections. They are ordinary standard-library types, not built-in ones (D-330, D-336):

| Module                  | Iteration order                        | Key requirement | Decisions           |
| ----------------------- | -------------------------------------- | --------------- | ------------------- |
| `std::sorted_map`       | by key, using `compare`                | `Compare`       | D-331, D-337        |
| `std::sorted_set`       | by element, using `compare`            | `Compare`       | D-333, D-337        |
| `std::ordered_map`      | the order keys were first inserted     | none            | D-331, D-337, D-340 |
| `std::ordered_set`      | the order elements were first inserted | none            | D-339, D-340        |
| `std::multimap`         | random per process, like `Map`         | none            | D-332, D-338        |
| `std::sorted_multimap`  | by key, using `compare`                | `Compare`       | D-332, D-338        |
| `std::ordered_multimap` | the order keys were first inserted     | none            | D-332, D-338, D-340 |

- A sorted collection is a persistent balanced tree with O(log n) lookup and update (D-331). It treats two keys as the same when `compare` returns `Equal`, and inserting such a key keeps the stored key and replaces only the value (D-341).
- In an insertion-ordered collection, inserting a key that is already present keeps its position and replaces its value, and a key that is removed and inserted again moves to the end (D-340).
- A multimap holds a `List<V>` under each key, in insertion order, with duplicates kept (D-332). Every key holds at least one value, so removing a key's last value removes the key, and looking up a missing key gives `[]` (D-364). A multimap's `size` counts its keys and its `count` counts its values (D-363).

_Note:_ the reference implementation writes these seven collections in Cheby, with no runtime kernel of their own, and ships them from M2 (D-336, D-664).

Their equality, hashing and debug printing are defined in [§3.13](#313-equality-hashing-and-debug-printing).

## 3.9 Function types

`fn(A, B) -> C` is the type of functions taking an `A` and a `B` and returning a `C` (D-083). `fn(A)` is `fn(A) -> Nil`. Top-level functions, local functions, closures and function captures all have function types. A generic top-level function is instantiated to a function type when it is used as a value.

Functions are values, but they have no structural equality or hash: comparing or hashing values that contain functions panics, and a function debug-prints as `<fn>` ([§3.13](#313-equality-hashing-and-debug-printing)) (D-070, D-233).

## 3.10 Never

`Never` is the type of expressions that never produce a value (D-161): `panic`, `todo`, and calls to functions declared `-> Never`. An expression of type `Never` takes the expected type when there is one, so it can be used wherever a value of any type is expected ([§3.12.5](#3125-expected-types-and-conversions)) (D-235). When there is no expected type, its type is `Never`. Arms of type `Never` do not constrain the type of a `case`: the `case` has the type of its other arms, and if every arm is `Never`, the `case` is `Never`.

A function declared `-> Never` must not return normally. Its body must have type `Never`, which in practice means it ends by panicking, by calling another `-> Never` function, or by a tail call to itself.

```cheby
fn unreachable(what: String) -> Never {
  panic as "unreachable: " + what
}
```

`Never` is not a subtype of other types, and the conversion does not reach inside other types (D-235). The function `unreachable` has type `fn(String) -> Never` and does not fit where `fn(String) -> Int` is expected. Instead, write a closure such as `fn(s) { unreachable(s) }`, whose body converts. Likewise, a `List<Never>` does not fit `List<Int>`.

A `Never` operand of a binary operator converts to the other operand's type, like any `Never` expression with an expected type (D-235, D-492). Otherwise `Never` has no special case. It is declared in no module, so it satisfies only empty interfaces ([§8.2](08-interfaces.md#82-satisfaction)). An overloadable operator, unary `-`, interpolation, an interface call or a bound on a `Never` value is therefore a compile error, as in `x < x` after `let x = panic`, and so are `%`, the bitwise operators and the shifts. Exhaustiveness treats `Never` as an opaque type, so a `case` on a `Never` subject needs a `_` or binding arm ([§6.9](06-patterns.md#69-exhaustiveness-and-reachability)) (D-492).

## 3.11 User-defined types and aliases

User-defined types are declared with `type` ([§4.3](04-declarations.md#43-type-declarations)). Each declaration introduces a new nominal type: two declarations with the same shape are different types.

A type alias `type UserId = Int` gives another name to an existing type (D-081). The alias and the aliased type are the same type and are interchangeable everywhere ([§4.4](04-declarations.md#44-type-aliases)). A refined alias, `type Port = Int where p => p > 0 && p < 65_536`, is still the same type as its definition. Its condition adds checks at the places where a program writes the alias, and changes nothing that type-checks ([§4.4.1](04-declarations.md#441-refined-aliases)) (D-2521).

## 3.12 Generics and type inference

### 3.12.1 Type parameters

Top-level functions and type declarations may have type parameters, written with angle brackets (D-049):

```cheby
type Pair<A, B> {
  first: A,
  second: B,
}

fn swap<A, B>(pair: Pair<A, B>) -> Pair<B, A> {
  Pair { first: pair.second, second: pair.first }
}
```

A type parameter of a function may have interface bounds ([§8.4](08-interfaces.md#84-bounds)).

Generic code is compiled once, over a uniform boxed representation (D-021). Type arguments are not kept at run time, except in the type descriptors carried by `dyn` values and by the function packages passed for bounds ([§8.6.1](08-interfaces.md#861-type-descriptors)) (D-236). Specialization is an implementation optimization and is not observable. Specialization across modules is limited to release builds ([§13.12.5](13-tooling.md#13125-build-profiles)) (D-251).

### 3.12.2 Where types are required

- Every top-level function must declare the types of all its parameters and its return type. A missing return type means `Nil` (D-011, D-083).
- Every `const` must declare its type (D-121).
- Every field of a type declaration must declare its type.

### 3.12.3 Inference inside bodies

Inside a function body, the types of `let` bindings, closure parameters, closure return types and local functions are inferred (D-011). Inference is local to one top-level function: it never looks at the bodies of other functions.

Local bindings are **monomorphic** (D-123). A closure bound with `let`, and a local named function, each have exactly one type, fixed by how they are used within the body. Only top-level functions can be generic.

```cheby
fn main() {
  let wrap = fn(x) { [x] }
  let a = wrap(1) // fixes wrap: fn(Int) -> List<Int>
  let b = wrap("hi") // compile error: expected Int, found String
}
```

### 3.12.4 Order of inference

Within a body, statements are checked in order, and within an expression, subexpressions are checked from left to right, with two exceptions (D-234, D-497):

- **Closures last.** In a call, including the call that a `|>` or a `use` desugars to and a constructor call, the arguments that are not closures or function captures are checked first, from left to right. Then the closure and capture arguments are checked, from left to right. Their expected parameter types come from the callee's signature, as instantiated by the other arguments. The position of a closure among the arguments therefore does not matter for inference. A local named function is checked where it is declared, like any other statement.
- **Result before arguments.** In a call of a generic function or constructor that has an expected type, the callee's result type is unified with the expected type before the arguments are checked, so the expectation reaches the arguments. A failed unification binds nothing, and the mismatch is reported on the result. A `dyn` expected type is not unified, and the result converts to it instead ([§3.12.5](#3125-expected-types-and-conversions)) (D-497).

This order concerns type checking only. Evaluation is always strictly left to right ([§5.15.1](05-expressions.md#5151-evaluation-order)) (D-120).

Some constructs need a known type at the point where they are checked. Others are resolved at the end of the body (D-234). Here "the body" is always the body of the enclosing top-level function or `test`, including every local function and closure inside it, so a constraint in a local function can be resolved by a call that comes after the local function's declaration:

- **Known at that point.** Field access `x.name` and record update `T { ..base, … }` require the type of `x` or `base` to be known when they are checked in this order ([§5.11.3](05-expressions.md#5113-field-access)) (D-213). So does each step of a field path in a record update, whose type comes from the field before it (D-1639). Otherwise it is a compile error that asks for a type annotation.
- **Resolved at the end of the body.** Operators whose meaning depends on the operand type ([§5.4](05-expressions.md#54-operators)): arithmetic, unary `-`, `<`, `<=`, `>`, `>=` and the bitwise operators. Also interface-qualified calls such as `Compare::compare(x, y)` ([§8.5](08-interfaces.md#85-calling-interface-functions)), the `Show` requirement of `{x}` interpolation ([§5.3.2](05-expressions.md#532-string-interpolation)), and conversions to `dyn I`: the check that the value's type satisfies `I` and the choice of its function package and type descriptor ([§3.12.5](#3125-expected-types-and-conversions)) (D-237). These are recorded and resolved after the whole top-level body has been inferred and numeric literals have been defaulted ([§3.3.4](#334-numeric-literals)) (D-133). Their result types are known before that: arithmetic, unary `-` and bitwise operators return the operands' type (D-118), comparisons return `Bool`, and an interface call's type follows from the interface signature. Interfaces have no type parameters and function names are not overloaded (D-045, D-165), so resolving such a constraint never changes a type. `==` and `!=` only require both operands to have the same type.
- **Still unknown at the end.** If a type that a deferred operator, interface call, interpolation or conversion to `dyn` depends on is still unknown after the top-level body has been inferred and literals defaulted, it is a compile error that asks for a type annotation.

For built-in numeric types, operators use the built-in operations ([§5.4.2](05-expressions.md#542-built-in-arithmetic)), and for other types the functions of the operand type's module ([§8.7](08-interfaces.md#87-operator-interfaces)). The rules above only fix when that choice is made.

```cheby
fn sum(numbers: List<Int>) -> Int {
  fn step(acc, rest) {
    case rest {
      [] => acc
      [first, ..tail] => step(acc + first, tail) // `+` is resolved at the end: Int
    }
  }
  step(0, numbers)
}

fn total(items: List<Item>) -> Int {
  list::fold(items, 0, fn(acc, item) { acc + item.price }) // `item` is an Item
}

fn sums(ps: List<Point>, qs: List<Point>) -> List<Float> {
  list::map(list::zip(ps, qs), fn((a, b)) { a.x + b.x }) // the closure is checked after `zip(ps, qs)`
}
```

```cheby
fn main() {
  let get_x = fn(p) { p.x } // compile error: type of `p` unknown, annotate `fn(p: Point)`
  let x = get_x(origin)
}

fn unused() {
  let f = fn(a, b) { a + b } // compile error: type of `a` unknown at the end of the body
}
```

### 3.12.5 Expected types and conversions

Type inference has no subtyping (D-235). The only implicit type changes are the two conversions below, and both happen only at the point where an expression is checked against an expected type, never inside another type.

When an expression is checked, it may have an **expected type**, known at that point in the order of [§3.12.4](#3124-order-of-inference). Expected types come from:

- a `let` annotation, for the bound expression;
- a parameter type of the callee's signature, as instantiated so far, for a function or closure argument;
- a function's declared result type, for its body block, and a closure's annotated return type, for its body;
- a constructor's declared field types, with the type's parameters as instantiated so far, for the field values, and the field types of a record update, for the updated fields, where a field path gives the type of its last field (D-1639);
- the element type of a list, for each element of a list literal, when the list type is expected;
- the element types of a tuple, for the elements of a tuple expression, when the tuple type is expected.

An expected type passes into the result of a block, into every arm body of a `case` and into the `else` block of a `guard` or `let guard` ([§5.18](05-expressions.md#518-guard-statements)).

The two conversions are:

- **`Never`.** An expression of type `Never` takes the expected type when there is one. Otherwise its type is `Never`, and as a `case` arm it does not constrain the type of the `case` ([§3.10](#310-never)).
- **`dyn`.** A value whose type satisfies `I` converts to `dyn I` where `dyn I` is the expected type when the value is checked ([§8.6](08-interfaces.md#86-dyn-values)). The conversion packages the value in O(1) in the size of the value, with no hidden traversal. Only the descriptor of a generic type such as `List<T>` is built from its arguments' descriptors, in time proportional to the size of the type ([§8.6](08-interfaces.md#86-dyn-values)) (D-237). A value of type `dyn I` where `dyn I` is expected is not packaged again. A value of type `dyn I` where `dyn J` is expected and `I` embeds `J` converts, because `dyn I` satisfies `J`, and so does one where `dyn` of an empty interface is expected, keeping its own descriptor (D-502). Otherwise the value's type is unified with the expected type as usual, so a type that is still unknown becomes `dyn I`, and `let shapes: List<dyn Shape> = []` is fine. If the value's type mentions a type parameter of the enclosing top-level function, that parameter must have a bound, which supplies its type descriptor ([§8.6.1](08-interfaces.md#861-type-descriptors)) (D-236). The check that the type satisfies `I` and the choice of package and descriptor are made at the end of the body ([§3.12.4](#3124-order-of-inference)), so `let x = 1` followed by `let d: dyn Show = x` and a use of `x` as a `U8` packages a `U8`. The type of a numeric literal is already known to be numeric, so it converts rather than becoming `dyn I`, and its concrete type is still fixed later or defaulted ([§3.3.4](#334-numeric-literals)) (D-237). If the value's type is still not fully known at the end, as in `let a: dyn Any = []` with nothing fixing the element type, it is a compile error that asks for an annotation (D-237).

Nothing converts inside another type. `List<Circle>` never becomes `List<dyn Shape>`, `fn() -> Circle` never becomes `fn() -> dyn Shape`, and an already-built `Option<Circle>` never becomes `Option<dyn Shape>`. `Some(circle)` checked against `Option<dyn Shape>` works, because the result of `Some` meets the expected type first, which makes the expected type of its field `dyn Shape` ([§3.12.4](#3124-order-of-inference)) (D-497). A whole list is converted with `list::map`, and a function with a closure.

Where no expected type is known, nothing converts. `let mixed = [circle, square]` is a type mismatch between `Circle` and `Square`, and the diagnostic suggests an annotation such as `List<dyn Shape>`.

```cheby
let n = case x {
  Some(v) => v
  None => panic
}                                                // Int: the `panic` arm takes the arm type

let shapes: List<dyn Shape> = [circle, square]   // OK: each element converts
let maybe: Option<dyn Shape> = Some(circle)      // OK: the field converts
let mixed = [circle, square]                     // error: Circle vs Square, suggests List<dyn Shape>
let all: List<dyn Shape> = circles               // error: List<Circle> does not convert
let converted: List<dyn Shape> = list::map(circles, fn(c) -> dyn Shape { c })   // OK

let f: fn(String) -> Int = unreachable           // error: found fn(String) -> Never
let g: fn(String) -> Int = fn(s) { unreachable(s) }   // OK
```

```cheby
fn as_shape(circle: Circle) -> dyn Shape {
  circle // OK: the body's expected type is `dyn Shape`
}
```

_Rationale:_ inference stays free of subtyping and variance, and every conversion is visible and cheap, as in Rust. Converting inside other types would need a bottom type with variance for `Never`, and hidden O(n) rebuilds for `dyn`, which are impossible for functions and channels (D-235).

### 3.12.6 Explicit type arguments

When a generic function's type arguments cannot be inferred, they are given with the turbofish `::<…>` (D-049):

```cheby
let empty = list::new::<Int>()
```

## 3.13 Equality, hashing and debug printing

Every type has built-in debug printing. Every type also has built-in structural equality and hashing, except that they panic when they reach a function value or a [handle](09-memory-model.md#95-handles-and-drop-functions) (D-033, D-070, D-189, D-233). None of the three can be overridden by user code (D-047). A standard-library type may name Cheby functions that implement them instead, so that collections with several internal shapes for the same contents compare, hash and print by contents (D-342). This uses `@std_hooks`, an attribute that only the standard library can write ([§4.8](04-declarations.md#48-attributes)) (D-482). Two values of such a type are equal when its equality function says so, whatever their internal constructors. A value hashes as the value that its hash function returns, never by its constructor, and it prints as the text of its debug function, without quotes, wherever it appears (D-584). Those functions never suspend, and a panic inside them, for example from `==` reaching a function value, unwinds like any other panic.

**Equality** (`==` and `!=`):

- Two values of an ADT are equal when they have the same constructor and all fields are equal.
- Tuples and lists are equal element by element. Maps and sets are equal when they have the same entries, regardless of order (D-093).
- Sorted collections are equal when they have the same entries ([§3.8](#38-list-map-and-set)). Insertion-ordered collections are equal only when they have the same entries in the same order, and their hash covers the order (D-343).
- Strings are equal when they have the same sequence of scalar values.
- Floats use reflexive equality ([§3.3.2](#332-float)) (D-069).
- Two `dyn I` values are equal when they hold values of the same type, including all type arguments, and those values are equal ([§8.6.1](08-interfaces.md#861-type-descriptors)) (D-236). Their descriptors are compared by structure, never by address (D-530), and each nominal type in them by its declaration, not by its name (D-1312). A `dyn` value that holds a `dyn` value counts as the inner value, for equality, hashing and debug printing alike (D-604).
- Both operands must have the same type. Comparing values of different types is a compile error.
- If a comparison reaches a function value or a handle (a `Sender`, `Receiver`, `Fiber`, `Scope`, `Selector`, `File`, `Listener`, `Connection`, `Child`, `Reader`, `Writer`, `Context` or `Hasher`, or a value of another external type), it panics (D-070, D-189, D-233, D-982, D-1566, D-1919, D-2133). A `seq::Seq` panics in the same way, whatever it holds, and the compiler warns of it as of a function (D-3284). Identity is never compared ([§9.1](09-memory-model.md#91-values-and-sharing)). When the compiler knows statically that a compared type contains a function type or a handle type, it emits a warning (D-070, D-233). It looks through tuples, built-in collections and the fields of every constructor of a named type, with the type arguments in place. It stops at type parameters of the enclosing item, at `dyn` values and at standard-library types that compare through their own functions, and it handles recursive types (D-518).

**Hashing** is consistent with equality: equal values hash equally. A `dyn` value's hash combines the hash of its descriptor with the hash of its value (D-236, D-530). A map or set hashes its entries independently of their order, and two maps or sets built with different seeds, such as one from a constant and one built at run time, compare and hash by their entries alone (D-538). Hashes are seeded per process (D-093), so hash values are not stable across runs and are not exposed as a stable API. Hashing panics on the same values as equality, so a value that contains a function or a handle cannot be a `Map` key or a `Set` element: inserting or looking it up panics (D-233).

**Debug printing** produces a textual representation of any value of any type (D-233), used by `{x:?}` interpolation ([§5.3.2](05-expressions.md#532-string-interpolation)) and by `assert` failure messages ([§11.5](11-errors-and-panics.md#115-assert)).

The debug format is Rust-like (D-134): `Point { x: 1.0, y: 2.0 }`, `Some(3)`, `[1, 2]`, `"text"`. It shows the fields of opaque types from other packages too, because debug output is for developers (D-134).

A `String` prints in double quotes with exactly the escapes that a string literal ([§2.5.3](02-lexical-structure.md#253-string-literals)) needs to read back as the same text: `\"`, `\\`, `\n`, `\t`, `\r`, `\{` for `{`, and `\u{…}` for every other control character. The digits of `\u{…}` are lower-case hex without leading zeros, such as `\u{0}`, `\u{1b}` and `\u{7f}` (D-557). Every other character is written as itself (D-531). Debug text of a string can therefore be pasted into a test as a literal.

Some standard-library types print differently (D-342):

- `Map`, `Set` and `multimap` values print as `map::from_list([…])`, `set::from_list([…])` and `multimap::from_list([…])`, so the text reads as the code that rebuilds the value (D-382). `Map` and `Set` list their entries sorted by each entry's printed text, so the output is the same on every run despite the random iteration order (D-344). The texts are compared as UTF-8 bytes, which is the order of scalar values and of `String`'s `compare`, so `10` comes before `9`. A map entry's text is that of the pair `(key, value)`, and a nested collection counts with its own sorted text (D-587). A `multimap` lists one pair per value: its keys sorted by their printed text, compared the same way, and each key's pairs in insertion order. Keys with the same printed text are ordered by the text of their pairs (D-847).
- Sorted and insertion-ordered collections list their entries in their own order, not their internal tree or list nodes (D-342).
- A `secret::Secret` prints as `<redacted>`, whatever it holds (D-1902).
- A `uuid::Uuid` prints as its text from `uuid::show`, such as `017f22e2-79b0-7cc3-98c4-dc0c0c07398f`, without quotes (D-2128).
- `io::Error` prints the same text as its `show`, a fixed message for each kind the standard library knows, and never the operating system's internal fields (D-345).

Values without printable structure print as fixed placeholders (D-233):

- A function value, whether a top-level function, a closure, a capture or a constructor used as a function, prints as `<fn>`.
- A `Sender` prints as `<Sender>` and a `Receiver` as `<Receiver>`.
- A `Fiber` prints as `<Fiber>`, a `Scope` as `<Scope>` and a `Selector` as `<Selector>` (D-647).
- A `File` prints as `<File>`, a `Listener` as `<Listener>` and a `Connection` as `<Connection>` (D-982). A `process::Child` prints as `<Child>`, a `process::Reader` as `<Reader>` and a `process::Writer` as `<Writer>` (D-1919). A `digest::Hasher` prints as `<Hasher>` (D-2133).
- A captured context prints as `<Context>` (D-1566).
- A lazy sequence, `seq::Seq`, prints as `<Seq>`, and its elements are not computed (D-3284).
- Any other value of an external type ([§12.5.3](12-targets-and-ffi.md#1253-external-types)) prints as its unqualified type name in angle brackets, such as `<Db>`.
- A `dyn I` value prints as the debug form of the value inside it.

Placeholders never show identity, addresses or contents, so identity stays unobservable ([§9.1](09-memory-model.md#91-values-and-sharing)). For example, `(1, fn(x) { x })` prints as `(1, <fn>)`.

## 3.14 Ordering

`Order` is the built-in ADT `Less | Equal | Greater`. The comparison operators `< <= > >=` are defined through the `compare` function of the operand type ([§8.7](08-interfaces.md#87-operator-interfaces)) (D-047). The following built-in types have built-in `compare` functions:

- The numeric types. On `Float` and `F32`, `compare` is a total order consistent with `==` ([§3.3.2](#332-float)): `-0.0` and `0.0` compare `Equal`, and all NaNs compare `Equal` to each other and `Greater` than every other float (D-135). This keeps sorting and sorted collections sound. The comparison operators follow this order too, not IEEE comparison, so `1.0 < x` is `True` when `x` is a NaN (D-527).
- `Bool`, with `False < True` (D-136).
- `String`, ordered by Unicode scalar values on every target (D-136).
- Tuples and `List`, ordered lexicographically when their elements are comparable (D-136).
