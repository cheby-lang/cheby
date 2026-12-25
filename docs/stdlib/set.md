# `std::set`

The hashed set `Set<T>` (§3.8, D-039). `Set` is a built-in type outside the prelude, and this module is its home module (§3.2, §7.6, D-481). The module does not declare the type again. Inside it the type is written `Set`, and other modules write `set::Set` after `import std::set`, or `Set` after `import std::set::{Set}`. Interface satisfaction treats the type as declared here (§8.2). In the form `cheby doc` prints:

```cheby
pub type Set<T>
```

`Set` is opaque. It is a persistent hash array mapped trie, so every update returns a new set, and the old one stays usable and shares most of its nodes with the new one (D-039).

- **Elements.** Elements need no interface. They are compared with `==` and hashed with the built-in structural hash (§3.13).
- **Order.** `to_list`, `fold`, `try_fold`, `each`, `any`, `all`, `find`, `count` and the callbacks of `filter` and `map` visit the elements in an order that depends on a per-process random seed and changes between runs (D-093). Inside a case of a property test the seed is the case's, so the order is the same when the case runs again ([`std::property`](property.md), D-1815). Programs that print or compare that order sort first, for example with [`to_sorted_list`](#to_sorted_list).
- **Kernels.** `new`, `size`, `is_empty`, `contains`, `insert`, `remove` and `to_list` are runtime kernels, and `from_list` is written in Cheby over `insert` (D-274, D-3116). The costs of all these are required (D-300). The other functions are written in Cheby over them, and their costs are informative. `insert` and `remove` update the set in place when it is unique (§9.3).
- **Equality, hashing and printing.** Two sets are `==` when they hold the same elements, in any order, and equal sets hash equally (D-093, §3.13). Debug printing writes `set::from_list([…])` with the elements sorted by their debug text, compared as UTF-8 bytes, so it is the same on every run (D-344, D-382, D-587).
- **Interfaces.** `Set` satisfies neither `Show` nor `Compare`, because its order changes between runs (§8.8, D-344).
- **Costs.** For a set of n elements, a lookup or an update takes O(log n), effectively constant. On JS the costs of this page hold amortized, as those of [`std::map`](map.md) do (D-2292, D-2293).

```cheby
test "sets compare by contents and print sorted" {
  let words = set::from_list(["pear", "apple", "pear"])
  assert words == set::from_list(["apple", "pear"])
  assert "{words:?}" == "set::from_list([\"apple\", \"pear\"])"
}
```

## Building

### `new`

```cheby
pub fn new<T>() -> Set<T>
```

Returns an empty set.

- **Cost:** O(1), required (D-300).

```cheby
test "new is empty" {
  let empty = set::new::<Int>()
  assert set::is_empty(empty)
  assert empty == set::from_list([])
}
```

### `from_list`

```cheby
pub fn from_list<T>(items: List<T>) -> Set<T>
```

Returns a set with the elements of `items`, each once.

- **Cost:** O(n log n), effectively O(n), where n is the length of `items`. Required (D-300).

```cheby
test "from_list drops repeats" {
  let digits = set::from_list([3, 1, 3, 2])
  assert set::size(digits) == 3
  assert set::to_sorted_list(digits) == [1, 2, 3]
}
```

## Size

### `size`

```cheby
pub fn size<T>(s: Set<T>) -> Int
```

Returns the number of elements (D-301).

- **Cost:** O(1), required (D-300).

```cheby
test "size counts elements" {
  assert set::size(set::from_list(["a", "b", "a"])) == 2
  assert set::size(set::new::<String>()) == 0
}
```

### `is_empty`

```cheby
pub fn is_empty<T>(s: Set<T>) -> Bool
```

Tells whether the set has no elements.

- **Cost:** O(1), required (D-300).

```cheby
test "is_empty tells an empty set" {
  assert set::is_empty(set::new::<Int>())
  assert !set::is_empty(set::from_list([0]))
}
```

## Lookup

### `contains`

```cheby
pub fn contains<T>(s: Set<T>, item: T) -> Bool
```

Tells whether `item` is in the set.

- **Cost:** O(log n), effectively constant. Required (D-300).

```cheby
test "contains looks an element up" {
  let seen = set::from_list(["/", "/a"])
  assert set::contains(seen, "/a")
  assert !set::contains(seen, "/b")
}
```

## Updating

### `insert`

```cheby
pub fn insert<T>(s: Set<T>, item: T) -> Set<T>
```

Returns the set with `item` added. The set is returned unchanged when `item` is already in it, so a stored element that is `==` to `item` is kept (D-588).

- **Cost:** O(log n), effectively constant. Required (D-300).

```cheby
test "insert adds an element once" {
  let start = set::from_list([1])
  let grown = set::insert(set::insert(start, 2), 2)
  assert grown == set::from_list([1, 2])
  assert start == set::from_list([1])
  assert list::fold([3, 4, 3], start, set::insert) == set::from_list([1, 3, 4])
}
```

### `remove`

```cheby
pub fn remove<T>(s: Set<T>, item: T) -> Set<T>
```

Returns the set without `item`. The set is returned unchanged when `item` is not in it.

- **Cost:** O(log n), effectively constant. Required (D-300).

```cheby
test "remove drops an element and ignores a missing one" {
  let held = set::from_list([1, 2])
  assert set::remove(held, 1) == set::from_list([2])
  assert set::remove(held, 5) == held
}
```

## Iterating

### `to_list`

```cheby
pub fn to_list<T>(s: Set<T>) -> List<T>
```

Returns the elements, in the set's per-process order (D-093). `set::from_list(set::to_list(s))` is `s`.

- **Cost:** O(n), required (D-300).

```cheby
test "to_list gives every element once" {
  let digits = set::from_list([2, 1, 2])
  assert list::sort(set::to_list(digits)) == [1, 2]
  assert set::from_list(set::to_list(digits)) == digits
}
```

### `to_sorted_list`

```cheby
pub fn to_sorted_list<T: Compare>(s: Set<T>) -> List<T>
```

Returns the elements sorted by `compare`, so the result is the same on every run (D-093, D-344). Elements that compare `Equal` without being `==` come in an order that may change between runs, which only a `compare` that disagrees with `==` can cause (§8.7).

- **Cost:** O(n log n) calls to `compare`. Informative.

```cheby
test "to_sorted_list orders the elements" {
  assert set::to_sorted_list(set::from_list(["b", "c", "a"])) == ["a", "b", "c"]
  assert set::to_sorted_list(set::new::<Int>()) == []
}
```

### `fold`

```cheby
pub fn fold<T, A>(s: Set<T>, initial: A, f: fn(A, T) -> A) -> A
```

Combines the elements, starting from `initial` and calling `f` once per element, in the set's per-process order (D-093).

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "fold visits every element once" {
  let digits = set::from_list([1, 2, 3])
  assert set::fold(digits, 0, int::add) == 6
  let grown = set::fold(digits, digits, fn(found, n) { set::insert(found, n * 10) })
  assert grown == set::from_list([1, 2, 3, 10, 20, 30])
}
```

### `each`

```cheby
pub fn each<T>(s: Set<T>, f: fn(T))
```

Calls `f` once per element, in the set's per-process order (D-093), for its effects.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "each calls the function once per element" {
  set::each(set::from_list([1, 2, 3]), fn(n) { assert n > 0 })
}
```

### `try_fold`

```cheby
pub fn try_fold<T, A, E>(s: Set<T>, initial: A, f: fn(A, T) -> Result<A, E>) -> Result<A, E>
```

Combines the elements like `fold`, in the set's per-process order (D-093), with a callback that can fail. It calls `f` once per element, stops calling it at the first `Err` and returns that `Err`, and otherwise returns `Ok` of the last result, which is `Ok(initial)` for an empty set (D-1080).

- **Fails:** the first `Err` that `f` returns.
- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "try_fold stops at the first error" {
  fn add_positive(total: Int, n: Int) -> Result<Int, Int> {
    case n > 0 {
      True => Ok(total + n)
      False => Err(n)
    }
  }
  assert set::try_fold(set::from_list([1, 2, 3]), 0, add_positive) == Ok(6)
  assert set::try_fold(set::from_list([1, -2, 3]), 0, add_positive) == Err(-2)
  assert set::try_fold(set::new(), 7, add_positive) == Ok(7)
  let stops = set::try_fold(set::from_list([1, 2, 3]), 0, fn(calls, _) {
    case calls {
      0 => Err("stopped")
      _ => panic as "not reached"
    }
  })
  assert stops == Err("stopped")
}
```

`try_fold`, `any`, `all` and `find` walk `to_list`, as `fold` does, so the list of elements is built before the first call, and stopping early saves calls but not that list (D-1082).

### `any`

```cheby
pub fn any<T>(s: Set<T>, predicate: fn(T) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for some element. It calls `predicate` in the set's per-process order (D-093), stops at the first such element, and is `False` for an empty set.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "any looks for a matching element" {
  let digits = set::from_list([1, 2, 3])
  assert set::any(digits, fn(n) { n > 2 })
  assert !set::any(digits, fn(n) { n > 3 })
  assert !set::any(set::new::<Int>(), fn(_) { True })
}
```

### `all`

```cheby
pub fn all<T>(s: Set<T>, predicate: fn(T) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for every element. It calls `predicate` in the set's per-process order (D-093), stops at the first element for which it returns `False`, and is `True` for an empty set.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "all needs every element to match" {
  let digits = set::from_list([1, 2, 3])
  assert set::all(digits, fn(n) { n > 0 })
  assert !set::all(digits, fn(n) { n > 1 })
  assert set::all(set::new::<Int>(), fn(_) { False })
}
```

### `find`

```cheby
pub fn find<T>(s: Set<T>, predicate: fn(T) -> Bool) -> Option<T>
```

Returns a element for which `predicate` returns `True`: the first one in the set's per-process order (D-093). It stops calling `predicate` at that element. When several elements match, which one it returns can change between runs, as the order of `fold` does (D-1082).

- **Fails:** `None` when no element matches.
- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "find returns a matching element" {
  let digits = set::from_list([1, 2, 3])
  assert set::find(digits, fn(n) { n > 2 }) == Some(3)
  assert set::find(digits, fn(n) { n > 3 }) == None
}
```

### `count`

```cheby
pub fn count<T>(s: Set<T>, predicate: fn(T) -> Bool) -> Int
```

Returns the number of elements for which `predicate` returns `True`, as `list::count` does for a list (D-1650). It calls `predicate` once per element, in the set's per-process order (D-093).

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "count counts the matching elements" {
  let digits = set::from_list([1, 2, 3, 4])
  assert set::count(digits, fn(n) { n % 2 == 0 }) == 2
  assert set::count(set::new::<Int>(), fn(_) { True }) == 0
}
```

### `sum`

```cheby
pub fn sum<T: Add + Compare>(s: Set<T>, zero: T) -> T
```

Adds the elements to `zero`, so the result for an empty set is `zero`, as `list::sum` does for a list (D-381, D-1650). It adds in sorted order, by `compare`, so the result is the same on every run and every target, although the set's iteration order is not (D-093, D-281). A `Set<Float>` thus has one sum everywhere, and a sum whose partial sums leave `Int`'s range panics on every run or on none.

- **Panics:** where `+` on `T` panics, such as `Int` overflow (D-025).
- **Cost:** O(n log n), for the sort, plus the calls to `compare` and `add`. Informative.

```cheby
test "sum adds every element once" {
  assert set::sum(set::from_list([1, 2, 3, 2]), 0) == 6
  assert set::sum(set::new::<Int>(), 0) == 0
}
```

## Transforming

### `filter`

```cheby
pub fn filter<T>(s: Set<T>, keep: fn(T) -> Bool) -> Set<T>
```

Returns the elements for which `keep` returns `True`. `keep` is called once per element.

- **Cost:** O(n), plus the calls to `keep`. Informative.

```cheby
test "filter keeps the matching elements" {
  let digits = set::from_list([1, 2, 3, 4])
  assert set::filter(digits, fn(n) { n % 2 == 0 }) == set::from_list([2, 4])
}
```

### `map`

```cheby
pub fn map<T, U>(s: Set<T>, f: fn(T) -> U) -> Set<U>
```

Returns the set of the results of `f`. `f` is called once per element, and results that are `==` become one element.

- **Cost:** O(n log n), effectively O(n), plus the calls to `f`. Informative.

```cheby
test "map can merge elements" {
  let digits = set::from_list([1, 2, 3, 4])
  assert set::map(digits, fn(n) { n / 2 }) == set::from_list([0, 1, 2])
}
```

## Combining

### `union`

```cheby
pub fn union<T>(s: Set<T>, other: Set<T>) -> Set<T>
```

Returns the elements that are in `s` or in `other`. Where both hold an element, the one in `s` is kept (D-588). It walks the smaller of the two sets (D-1447).

- **Cost:** O(m log (n + k)), effectively O(m), where k is the size of `other` and m the smaller of n and k. Informative.

```cheby
test "union joins two sets" {
  let low = set::from_list([1, 2, 3])
  let high = set::from_list([3, 4])
  assert set::union(low, high) == set::from_list([1, 2, 3, 4])
}
```

```cheby
test "union keeps the elements of its first set" {
  let small = set::from_list([-0.0])
  let large = set::from_list([0.0, 1.0, 2.0])
  let from_small = set::union(small, large)
  let from_large = set::union(large, small)
  assert "{from_small:?}" == "set::from_list([-0.0, 1.0, 2.0])"
  assert "{from_large:?}" == "set::from_list([0.0, 1.0, 2.0])"
}
```

### `intersection`

```cheby
pub fn intersection<T>(s: Set<T>, other: Set<T>) -> Set<T>
```

Returns the elements of `s` that are also in `other`, so where both hold an element, the one in `s` is kept (D-588). It walks the smaller of the two sets (D-1447).

- **Cost:** O(m log (n + k)), effectively O(m), where k is the size of `other` and m the smaller of n and k. Informative.

```cheby
test "intersection keeps the shared elements" {
  let low = set::from_list([1, 2, 3])
  let high = set::from_list([2, 3, 4])
  assert set::intersection(low, high) == set::from_list([2, 3])
}
```

```cheby
test "intersection keeps the elements of its first set" {
  let small = set::from_list([-0.0, 5.0])
  let large = set::from_list([0.0, 1.0, 2.0])
  let from_small = set::intersection(small, large)
  let from_large = set::intersection(large, small)
  assert "{from_small:?}" == "set::from_list([-0.0])"
  assert "{from_large:?}" == "set::from_list([0.0])"
}
```

### `difference`

```cheby
pub fn difference<T>(s: Set<T>, other: Set<T>) -> Set<T>
```

Returns the elements of `s` that are not in `other`. It walks the smaller of the two sets (D-1447).

- **Cost:** O(m log (n + k)), effectively O(m), where k is the size of `other` and m the smaller of n and k. Informative.

```cheby
test "difference removes the elements of the second set" {
  let low = set::from_list([1, 2, 3])
  let high = set::from_list([2, 3, 4])
  assert set::difference(low, high) == set::from_list([1])
}
```

```cheby
test "difference gives the same set from either size" {
  let many = set::from_list([1, 2, 3, 4, 5])
  let few = set::from_list([2, 9])
  assert set::difference(many, few) == set::from_list([1, 3, 4, 5])
  assert set::difference(few, many) == set::from_list([9])
}
```

### `is_subset`

```cheby
pub fn is_subset<T>(s: Set<T>, other: Set<T>) -> Bool
```

Tells whether every element of `s` is in `other`. It stops at the first element that is not, and gives `False` at once when `s` is larger than `other` (D-1447).

- **Cost:** O(1) when n is larger than k, the size of `other`, and O(n log k), effectively O(n), otherwise. Informative.

```cheby
test "is_subset checks every element" {
  let small = set::from_list([1, 2])
  let large = set::from_list([1, 2, 3])
  assert set::is_subset(small, large)
  assert !set::is_subset(large, small)
  assert set::is_subset(set::new(), small)
}
```
