# `std::gen`

Generators for property tests (D-1800). A `Generator<T>` describes how to draw a value of type `T`. [`std::property`](property.md) draws from generators, runs a body on what they give, and makes a failing case smaller without help from the author of the generator (D-1803). Generators are values because an interface function cannot return `Self` without taking it, so no interface can pick a generator from a type (D-209, ADR-0037, [ADR-0087](../adr/0087-recorded-choices-instead-of-shrinkers.md)).

```cheby
pub type Generator<T>
```

- **Values.** `Generator<T>` is opaque. A generator is built when its function runs, and draws nothing until `std::property` or [`sample`](#sample) uses it. It holds functions, so no constant can hold one (§4.5), `==` and hashing panic when they reach one, and it debug-prints with `<fn>` for each function (§3.13, D-233, D-1822).
- **Constants.** The functions of this module run in constants, so a constant may hold what [`sample`](#sample) returns, though not a `Generator`, which is E0068 (D-1977).
- **Inside a generator.** A function given to [`map`](#map), [`then`](#then) or [`filter`](#filter) must not call `property::draw`, which panics there. A value that depends on another is drawn with `then` (D-1966).
- **Nesting.** Calls of this module count toward the three levels of W0015 as any call does, so `property::for_all(gen::list(gen::option(gen::int())))` warns. Bind a nested generator with `let` first, as in `let values = gen::list(gen::option(gen::int()))` (D-1978).
- **Choices.** Every generator is built from choices. A choice is an `Int` from 0 to a bound of at most `int::max_safe`, and choice 0 gives the simplest value. A case of a property records its choices, and shrinking edits that record and draws again, so a generator is never asked to shrink a value (D-1803).
- **What shrinking moves toward.** Integers move toward `0`, floats toward whole numbers and `0.0`, lists, strings and `Bytes` toward shorter, [`one_of`](#one_of) and [`element`](#element) toward their first argument, `Option` toward `None`, `Result` toward `Ok` and `Bool` toward `False`. A generator built from these inherits it. Write the simplest alternative first.
- **No size.** No generator takes a size, and none changes over a run. Each mixes small values, the boundaries of its range and uniform draws. A list or a string is short on average and at most 100 long, unless [`list_between`](#list_between) says otherwise (D-1818).
- **Rejected draws.** A draw is rejected when [`filter`](#filter) finds no value, when a case has made more than 10,000 choices, or when generators nest deeper than 500. `std::property` then skips the case, and `sample` leaves the draw out. No generator panics (D-1805, D-1812, D-1822).
- **Other types.** This module holds the generators of the built-in types. Those of the data types of std's other modules are in five modules under it, such as `clock::duration()` of `std::gen::clock` and `collections::sorted_map_of(key, value)` of `std::gen::collections`: see [Types of other modules](#types-of-other-modules) (D-1821, D-2016). A package ships the generators of its own types in their modules: see [Generators for your own types](#generators-for-your-own-types) (D-1982). `std::secret` has none, and a generator of secrets is `gen::map(g, secret::new)` ([`std::secret`](secret.md), D-1972).
- **Not promised.** Which values a seed gives, how they are distributed and what a shrink ends at may change in any release. A test must not depend on them. Native and JS draw the same values from the same choices within one toolchain version (D-232, D-1808).
- **Written in Cheby.** The module has no kernels. It is written over `std::random`'s seeded generator and the modules of the built-in types, and it imports nothing else (D-1823, D-2016).
- **Status.** This module is in tier 4. Wave 1 of property testing ships it whole on native, and it runs on JS unchanged with M4's JS runtime (D-1846, D-1847).

Drawing costs time in proportion to the choices made, plus the calls of the functions given to the combinators. The costs are informative.

## Looking at a generator

### `sample`

```cheby
pub fn sample<T>(generator: Generator<T>, seed: Int, count: Int) -> List<T>
```

Draws `count` times from `generator`, with choices that follow from `seed`, and returns the values in the order drawn. A draw that is rejected is left out, so the list can be shorter than `count`. A `count` of zero or less gives `[]`. It is for looking at what a generator gives, in the REPL or while writing one. A property draws through `std::property` instead.

- The same generator, seed and count give the same list, within one toolchain version (D-1808).

```cheby
test "sample draws the same values for the same seed" {
  assert gen::sample(gen::int(), 7, 5) == gen::sample(gen::int(), 7, 5)
  assert list::length(gen::sample(gen::int(), 7, 5)) == 5
  assert gen::sample(gen::int(), 7, 0) == []
}
```

## Combinators

### `constant`

```cheby
pub fn constant<T>(value: T) -> Generator<T>
```

A generator that always gives `value` and makes no choice.

```cheby
test "constant always gives its value" {
  assert gen::sample(gen::constant(7), 0, 3) == [7, 7, 7]
}
```

### `map`

```cheby
pub fn map<T, U>(generator: Generator<T>, f: fn(T) -> U) -> Generator<U>
```

Draws from `generator` and gives `f` of the value. It shrinks as `generator` does, and the value goes through `f` again after every shrink step, so what `f` guarantees holds for the reported value too (D-1803). This is the transforming combinator. The generator of a `Map` is [`map_of`](#map_of).

```cheby
test "map applies its function to every value" {
  let evens = gen::map(gen::int_between(0, 10), fn(n) { n * 2 })
  assert list::all(gen::sample(evens, 0, 50), fn(n) { n % 2 == 0 })
}
```

### `then`

```cheby
pub fn then<T, U>(generator: Generator<T>, next: fn(T) -> Generator<U>) -> Generator<U>
```

Draws a value from `generator`, and then draws from the generator that `next` returns for it. It is written with `use` (§5.10), and builds a value whose parts depend on each other. In the body of a property, two calls of `property::draw` do the same with a plain `let`.

```cheby
test "then draws from a generator that depends on the first value" {
  fn ordered() -> gen::Generator<(Int, Int)> {
    use low <- gen::then(gen::int_between(0, 100))
    use high <- gen::map(gen::int_between(low, 100))
    (low, high)
  }
  assert list::all(gen::sample(ordered(), 0, 50), fn((low, high)) { low <= high })
}
```

### `filter`

```cheby
pub fn filter<T>(generator: Generator<T>, keep: fn(T) -> Bool) -> Generator<T>
```

Draws from `generator` until `keep` returns `True` for a value, ten times at most, and gives that value. When no draw passes, the draw is rejected, and a property skips the case (D-1812). A generator that builds only fitting values, with [`map`](#map) or [`then`](#then), skips nothing and should be preferred where one is easy to write.

```cheby
test "filter keeps only what passes" {
  let odd = gen::filter(gen::int_between(0, 100), fn(n) { n % 2 == 1 })
  assert list::all(gen::sample(odd, 0, 50), fn(n) { n % 2 == 1 })
}
```

### `one_of`

```cheby
pub fn one_of<T>(first: Generator<T>, others: List<Generator<T>>) -> Generator<T>
```

Draws from `first` or from one of `others`, each equally likely. `first` is apart so that the list of generators cannot be empty, as in `decode::one_of`. Shrinking moves toward `first`, so the simplest alternative goes there.

```cheby
test "one_of draws from one of its generators" {
  let small_or_large = gen::one_of(gen::int_between(0, 9), [gen::int_between(1000, 1009)])
  let values = gen::sample(small_or_large, 0, 50)
  assert list::all(values, fn(n) { n <= 9 || n >= 1000 })
  assert gen::sample(gen::one_of(gen::constant(1), []), 0, 2) == [1, 1]
}
```

### `element`

```cheby
pub fn element<T>(first: T, others: List<T>) -> Generator<T>
```

Gives `first` or one of `others`, each equally likely. Shrinking moves toward `first`.

```cheby
test "element gives one of its values" {
  let side = gen::element("heads", ["tails"])
  assert list::all(gen::sample(side, 0, 20), fn(s) { s == "heads" || s == "tails" })
}
```

### `frequency`

```cheby
pub fn frequency<T>(
  first: (Int, Generator<T>),
  others: List<(Int, Generator<T>)>,
) -> Generator<T>
```

Draws from one of the generators, each as likely as its weight is large among the weights. A weight of zero or less leaves its generator out, and when every weight is so, `frequency` draws from `first`'s generator. Weights whose sum is larger than `int::max_safe` are scaled down in proportion, so `frequency` never panics (D-1985). Shrinking moves toward `first`.

```cheby
test "frequency leaves out a generator whose weight is zero" {
  let others = [(1, gen::constant(1)), (0, gen::constant(2))]
  let mostly_zero = gen::frequency((9, gen::constant(0)), others)
  assert list::all(gen::sample(mostly_zero, 0, 100), fn(n) { n == 0 || n == 1 })
}
```

### `pair`

```cheby
pub fn pair<A, B>(first: Generator<A>, second: Generator<B>) -> Generator<(A, B)>
```

Draws from `first` and then from `second`, and gives both as a tuple.

```cheby
test "pair draws a tuple" {
  let cells = gen::pair(gen::int_between(0, 7), gen::bool())
  assert list::all(gen::sample(cells, 0, 20), fn((column, _)) { column >= 0 && column <= 7 })
}
```

### `triple`

```cheby
pub fn triple<A, B, C>(
  first: Generator<A>,
  second: Generator<B>,
  third: Generator<C>,
) -> Generator<(A, B, C)>
```

Draws from `first`, `second` and `third` in that order, and gives the three values as a tuple.

```cheby
test "triple draws three values" {
  let colors = gen::triple(gen::u8(), gen::u8(), gen::u8())
  assert list::length(gen::sample(colors, 0, 4)) == 4
}
```

### `lazy`

```cheby
pub fn lazy<T>(make: fn() -> Generator<T>) -> Generator<T>
```

A generator that calls `make` each time it draws, and draws from the generator that `make` returns. A generator is a value built when its function runs, so a generator that refers to itself, such as the generator of a tree, must reach itself through `lazy`, or building it never ends. Unlike `decode::lazy` it takes no placeholder, because a generator runs only when it draws (D-1822).

- A recursion that does not stop by itself is ended by the limits on choices and on nesting: the draw is rejected (D-1805). Put the alternative that ends the recursion first, so that shrinking moves toward it.

```cheby
test "lazy lets a generator refer to itself" {
  fn depth() -> gen::Generator<Int> {
    let deeper = gen::map(gen::lazy(depth), fn(d) { d + 1 })
    gen::one_of(gen::constant(0), [deeper])
  }
  assert list::all(gen::sample(depth(), 0, 50), fn(d) { d >= 0 })
}
```

Without `lazy`, `depth()` would call itself before it could return, and overflow the stack.

## Numbers and `Bool`

### `bool`

```cheby
pub fn bool() -> Generator<Bool>
```

Gives `False` or `True`, each equally likely. Shrinking moves toward `False`.

```cheby
test "bool gives both values" {
  let flags = gen::sample(gen::bool(), 0, 100)
  assert list::contains(flags, True) && list::contains(flags, False)
}
```

### `int`

```cheby
pub fn int() -> Generator<Int>
```

Gives an `Int` from `int::min_safe` to `int::max_safe`, on every target (D-1819). It favors small numbers, `0`, `1`, `-1` and the two bounds. Shrinking moves toward `0`, and to the positive number before the negative one of the same size.

- The range is the one in which `Int` is exact on JS (D-037), so a property sees the same numbers on both targets. To test near the ends of `Int` on native, use `gen::int_between(int::min_value, int::max_value)`.

```cheby
test "int stays in the safe range" {
  let numbers = gen::sample(gen::int(), 0, 100)
  assert list::all(numbers, fn(n) { n >= int::min_safe && n <= int::max_safe })
}
```

### `int_between`

```cheby
pub fn int_between(low: Int, high: Int) -> Generator<Int>
```

Gives an `Int` from `low` to `high`, both included. When `high` is less than `low`, the bounds swap roles, as in `random::int_between` (D-654). It favors the two bounds and the numbers near `0` in the range. Shrinking moves toward `0` when the range holds it, and otherwise toward the bound nearer to `0`.

- **Panics:** on JS, when a drawn number is outside the safe range, which needs a bound outside it (D-037).

```cheby
test "int_between includes both bounds and swaps them" {
  assert list::all(gen::sample(gen::int_between(1, 6), 0, 100), fn(n) { n >= 1 && n <= 6 })
  assert list::all(gen::sample(gen::int_between(6, 1), 0, 100), fn(n) { n >= 1 && n <= 6 })
  assert gen::sample(gen::int_between(3, 3), 0, 2) == [3, 3]
}
```

### `float`

```cheby
pub fn float() -> Generator<Float>
```

Gives any `Float`: finite values of every size, `0.0` and `-0.0`, both infinities and NaN (D-1820). Shrinking moves toward `0.0`, to whole numbers before fractions, and to finite values before the infinities and NaN.

- `==` on floats is reflexive in Cheby, so `x == x` holds for every value drawn, NaN included (§3.3, D-069). Arithmetic on NaN and the infinities still gives NaN and infinities. A property about finite arithmetic uses [`finite_float`](#finite_float) or [`float_between`](#float_between).

```cheby
test "float also gives values that are not finite" {
  let values = gen::sample(gen::float(), 0, 1000)
  assert list::any(values, fn(x) { !float::is_finite(x) })
  assert list::all(values, fn(x) { x == x })
}
```

### `finite_float`

```cheby
pub fn finite_float() -> Generator<Float>
```

Gives any finite `Float`, both zeros included. It never gives an infinity or NaN.

```cheby
test "finite_float gives finite values only" {
  assert list::all(gen::sample(gen::finite_float(), 0, 1000), float::is_finite)
}
```

### `float_between`

```cheby
pub fn float_between(low: Float, high: Float) -> Generator<Float>
```

Gives a finite `Float` from `low` to `high`, both included. When `high` is less than `low`, the bounds swap roles. An infinite bound stands for the largest finite value of its sign, and a NaN bound for `0.0`, so every pair of bounds is valid. Shrinking moves toward `0.0` when the range holds it, and otherwise toward the bound nearer to it.

```cheby
test "float_between stays within its bounds" {
  let shares = gen::sample(gen::float_between(0.0, 1.0), 0, 100)
  assert list::all(shares, fn(x) { x >= 0.0 && x <= 1.0 })
}
```

### The sized integers

```cheby
pub fn i8() -> Generator<I8>
pub fn i16() -> Generator<I16>
pub fn i32() -> Generator<I32>
pub fn i64() -> Generator<I64>
pub fn u8() -> Generator<U8>
pub fn u16() -> Generator<U16>
pub fn u32() -> Generator<U32>
pub fn u64() -> Generator<U64>
```

Each gives any value of its type, from the type's `min_value` to its `max_value`, on every target, since these types are exact on JS too (D-106, D-1819). Each favors `0`, the numbers near it and its two bounds, and shrinks toward `0`.

```cheby
test "the sized integers cover their types" {
  assert list::length(gen::sample(gen::u8(), 0, 10)) == 10
  assert list::length(gen::sample(gen::i8(), 0, 10)) == 10
  assert list::length(gen::sample(gen::u64(), 0, 10)) == 10
}
```

### `f32`

```cheby
pub fn f32() -> Generator<F32>
```

Gives any `F32`, with the infinities and NaN, as [`float`](#float) does for `Float`.

```cheby
test "f32 draws values" {
  assert list::length(gen::sample(gen::f32(), 0, 10)) == 10
}
```

## Text and bytes

### `string`

```cheby
pub fn string() -> Generator<String>
```

Gives a `String` of any Unicode scalar values, most of them ASCII, with the lengths of D-1818: short on average and at most 100 code points. Shrinking moves toward shorter strings and toward the letter `a`.

```cheby
test "string gives short strings" {
  assert list::all(gen::sample(gen::string(), 0, 100), fn(text) { string::length(text) <= 100 })
}
```

### `ascii_string`

```cheby
pub fn ascii_string() -> Generator<String>
```

Gives a `String` of printable ASCII characters, U+0020 to U+007E, with the lengths of [`string`](#string).

```cheby
test "ascii_string gives printable ASCII only" {
  let texts = gen::sample(gen::ascii_string(), 0, 100)
  assert list::all(texts, fn(text) {
    list::all(string::to_code_point_values(text), fn(c) { c >= 32 && c <= 126 })
  })
}
```

### `string_of`

```cheby
pub fn string_of(alphabet: String) -> Generator<String>
```

Gives a `String` whose code points all come from `alphabet`, with the lengths of [`string`](#string). An empty `alphabet` gives only `""`. Shrinking moves toward shorter strings and toward the first code point of `alphabet`.

```cheby
test "string_of uses only its alphabet" {
  let texts = gen::sample(gen::string_of("ab"), 0, 100)
  assert list::all(texts, fn(text) {
    list::all(string::to_code_points(text), fn(c) { c == "a" || c == "b" })
  })
  assert gen::sample(gen::string_of(""), 0, 2) == ["", ""]
}
```

### `bytes`

```cheby
pub fn bytes() -> Generator<bytes::Bytes>
```

Gives a `Bytes` value of any bytes, short on average and at most 100 long. Shrinking moves toward shorter values and toward zero bytes.

```cheby
test "bytes gives short values" {
  assert list::all(gen::sample(gen::bytes(), 0, 100), fn(data) { bytes::length(data) <= 100 })
}
```

## Collections

### `list`

```cheby
pub fn list<T>(elements: Generator<T>) -> Generator<List<T>>
```

Gives a list whose elements are drawn from `elements`, short on average, often empty and at most 100 long (D-1818). Shrinking removes elements, and then moves the elements that stay toward their simplest values.

```cheby
test "list gives lists of drawn elements" {
  let rolls = gen::sample(gen::list(gen::int_between(1, 6)), 0, 100)
  assert list::all(rolls, fn(xs) {
    list::length(xs) <= 100 && list::all(xs, fn(n) { n >= 1 && n <= 6 })
  })
}
```

### `non_empty_list`

```cheby
pub fn non_empty_list<T>(elements: Generator<T>) -> Generator<List<T>>
```

As [`list`](#list), with at least one element.

```cheby
test "non_empty_list never gives the empty list" {
  let flags = gen::sample(gen::non_empty_list(gen::bool()), 0, 100)
  assert list::all(flags, fn(xs) { !list::is_empty(xs) })
}
```

### `list_between`

```cheby
pub fn list_between<T>(elements: Generator<T>, low: Int, high: Int) -> Generator<List<T>>
```

Gives a list of `low` to `high` elements, both included. A bound below zero counts as zero, and when `high` is less than `low` the bounds swap roles. This is the way to ask for lists longer than 100.

```cheby
test "list_between bounds the length" {
  let hands = gen::sample(gen::list_between(gen::int_between(1, 52), 5, 7), 0, 50)
  assert list::all(hands, fn(xs) { list::length(xs) >= 5 && list::length(xs) <= 7 })
}
```

### `option`

```cheby
pub fn option<T>(value: Generator<T>) -> Generator<Option<T>>
```

Gives `None`, or `Some` of a value drawn from `value`. Shrinking moves toward `None`.

```cheby
test "option gives None and Some" {
  let values = gen::sample(gen::option(gen::constant(1)), 0, 100)
  assert list::contains(values, None) && list::contains(values, Some(1))
}
```

### `result`

```cheby
pub fn result<T, E>(ok: Generator<T>, error: Generator<E>) -> Generator<Result<T, E>>
```

Gives `Ok` of a value drawn from `ok`, or `Err` of a value drawn from `error`. Shrinking moves toward `Ok`.

```cheby
test "result gives Ok and Err" {
  let values = gen::sample(gen::result(gen::constant(1), gen::constant("no")), 0, 100)
  assert list::contains(values, Ok(1)) && list::contains(values, Err("no"))
}
```

### `map_of`

```cheby
pub fn map_of<K, V>(keys: Generator<K>, values: Generator<V>) -> Generator<map::Map<K, V>>
```

Gives a `Map` whose keys are drawn from `keys` and whose values are drawn from `values`. It draws a list of pairs, with the lengths of [`list`](#list), and builds the map from it, so a key drawn twice keeps its last value and the map can be smaller than the list. Shrinking removes entries. The function is not named `map`, which transforms a generator, and `std::map` ships no `generator`, because every program depends on that module (D-1821).

- Inside a case of a property the map's iteration order follows the case's hash seed, so it is the same when the case runs again (D-1815).

```cheby
test "map_of draws keys and values" {
  let stock = gen::sample(gen::map_of(gen::int_between(1, 9), gen::bool()), 0, 50)
  assert list::all(stock, fn(m) { list::all(map::keys(m), fn(k) { k >= 1 && k <= 9 }) })
}
```

### `set_of`

```cheby
pub fn set_of<T>(elements: Generator<T>) -> Generator<set::Set<T>>
```

Gives a `Set` of values drawn from `elements`, built from a drawn list as [`map_of`](#map_of) builds a map, so it can be smaller than that list. Shrinking removes elements.

```cheby
test "set_of draws elements" {
  let hands = gen::sample(gen::set_of(gen::int_between(1, 6)), 0, 50)
  assert list::all(hands, fn(s) { set::size(s) <= 6 })
}
```

## Types of other modules

The generators of the data types of std's other modules are in five modules under this one, each with its page, and a test imports the one it needs beside `std::gen` (D-2016):

| Module                                        | Generators                                                                                                                                  |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| [`std::gen::collections`](gen/collections.md) | `heap_of`, `multimap_of`, `ordered_map_of`, `ordered_multimap_of`, `ordered_set_of`, `sorted_map_of`, `sorted_multimap_of`, `sorted_set_of` |
| [`std::gen::clock`](gen/clock.md)             | `duration`, `instant`, `timestamp`                                                                                                          |
| [`std::gen::text`](gen/text.md)               | `json_value`, `url`, `filepath`                                                                                                             |
| [`std::gen::web`](gen/web.md)                 | `http_method`, `http_request`, `http_response`                                                                                              |
| [`std::gen::system`](gen/system.md)           | `process_status`, `process_output`, `log_level`                                                                                             |

Each imports `std::gen` and only the modules its generators and their tests need, so a test that imports `std::gen::clock` loads `std::time` and not `std::http`, and one that imports only `std::gen` loads none of them (D-1177, D-1824, D-2016). `std::gen::web` also imports `std::gen::text`, for a test that checks `text::url`'s URLs against `std::http`, and `std::gen::collections`, `std::gen::text` and `std::gen::web` import `std::property` for the properties of their types (D-2017, D-2023). `std::gen::system` has no properties and does not import it. `std::gen::clock` has none in wave 1, and with wave 2 it imports `std::property`, `std::selector`, `std::channel` and `std::fiber` for the properties of `std::time` and `std::selector`, the last two already loaded by the first two (D-2034). With wave 4, `std::gen::web` also imports `std::channel`, `std::fiber`, `std::io`, `std::map` and `std::net` for its tests and properties of the network inside a case, which add no module to what it loads, since `std::http` and `std::property` load them already (D-2227, D-2237). No item of an area module outside its tests mentions `std::property`, so a program that uses the generators of an area module without property tests does not load it (D-2237). No other module of the standard library imports `std::gen` or an area module, except `std::property`, which imports `std::gen` alone, so a program that uses `std::duration` or `std::json` without property tests loads neither (D-2018). Handles, error types, types that only carry functions and `secret::Secret` have no generator (D-1821, D-1972). A package keeps the convention of [Generators for your own types](#generators-for-your-own-types) and ships its generators in the modules of its types (D-1982, D-2016).


## Generators for your own types

_This section is informative._ A generator for a type of your own is an ordinary function that returns a `Generator`, and the module of the type ships it as `generator`, with one parameter for each type parameter (D-1821). Nothing derives it from the type (D-057).

A record takes one line for each field. The last step is `map`, and the steps before it are `then`:

```cheby
pub type User {
  name: String,
  age: Int,
  admin: Bool,
}

pub fn generator() -> gen::Generator<User> {
  use name <- gen::then(gen::string())
  use age <- gen::then(gen::int_between(0, 130))
  use admin <- gen::map(gen::bool())
  User { name: name, age: age, admin: admin }
}
```

A type with several variants uses `one_of`, with the simplest variant first, because shrinking moves toward it:

```cheby
pub exposed type Shape {
  Circle { radius: Float },
  Rect { width: Float, height: Float },
  Dot,
}

fn side() -> gen::Generator<Float> {
  gen::float_between(0.0, 100.0)
}

fn rect() -> gen::Generator<Shape> {
  use width <- gen::then(side())
  use height <- gen::map(side())
  Rect { width: width, height: height }
}

pub fn generator() -> gen::Generator<Shape> {
  gen::one_of(gen::constant(Dot), [
    gen::map(side(), fn(radius) { Circle { radius: radius } }),
    rect(),
  ])
}
```

A recursive type reaches itself through `lazy`, and a generic one takes a generator for each type parameter:

```cheby
pub type Tree<T> {
  Leaf,
  Node(Tree<T>, T, Tree<T>),
}

pub fn generator<T>(values: gen::Generator<T>) -> gen::Generator<Tree<T>> {
  let subtree = gen::lazy(fn() { generator(values) })
  gen::one_of(gen::constant(Leaf), [
    gen::map(gen::triple(subtree, values, subtree), fn((left, value, right)) {
      Node(left, value, right)
    }),
  ])
}
```

A type that keeps an invariant is generated through the function that keeps it. Shrinking edits the choices and calls that function again, so the reported value still has the invariant (D-1803):

```cheby
pub fn generator() -> gen::Generator<IdSet> {
  gen::map(gen::list(gen::int_between(1, 1000)), from_list)
}
```

For an opaque type of another package this is the only way, because its constructors are not visible outside its package (§4.3.4).

A library ships its `generator` functions as ordinary code, since a dependency's tests are not compiled in its user's build (D-1894). So a library with a generator brings `std::gen`, and every module that the generator's module imports, into the programs of its users, also when they write no property test (D-1177, D-1982). A generator built on an area module, such as `clock::duration()`, brings that module and the std modules it imports as well, `std::time` for `std::gen::clock` (D-2016).
