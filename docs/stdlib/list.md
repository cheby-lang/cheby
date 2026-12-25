# `std::list`

Functions for the built-in `List<T>` (§3.8). `List` is in the prelude (§3.2), list literals and list patterns are syntax (§5.13, §6.6), and this module is where the type is declared (§8.2):

```cheby
pub type List<T>
```

A `List` is a persistent, immutable RRB-tree vector, not a linked list (D-039, ADR-0018). Reading or updating at an index, adding at either end, concatenating and slicing all take O(log n) at most (§3.8). The kernels, the functions that build, read or cut the tree, are implemented in the runtime, and the other functions are written in Cheby over them (D-274). The kernels are `length`, `get`, `append`, `set`, `slice` and `unique` (D-484), and `take`, `drop` and `split_at` are `slice`s (D-3116). `push` and `prepend` are compiler intrinsics over the runtime's helpers, with no kernel between (D-1758). The costs of the kernels, of the three over `slice` and of these two are required and the others' informative (D-300).

The kernels have no effects, so compile-time evaluation runs them, and they may be called while a constant is computed (D-360, §4.5).

The functions that return a changed list, such as `push`, `prepend`, `append` and `set`, update their first argument in place when it is unique (§9.3). A list built with `push` in a fold therefore costs amortized O(1) per element, and so does one built with `prepend`, or taken apart from either end with `[first, ..rest]` or `[..rest, last]` when the match is its last use: a list of more than 32 elements keeps the leaf at each end outside its tree, and the tree changes once per 32 elements (D-1757). `slice`, `take` and `drop` cut a unique list in place too, and release the elements they cut that no other list holds (§9.2); `split_at` reuses a unique list for its back half (D-894).

On JS a `List` is a view of a JS array with room at both ends, not a tree, and the costs of this page hold amortized (D-2291). The newest version of a list grows and changes in place, whether or not older versions are still held, so building, walking and updating a list costs about what it costs with a JS array. An older version that is changed or read after that is built again first, in O(log n) amortized. A list that holds handles is copied when it is shared and changed ([§9.8](../spec/09-memory-model.md#98-memory-on-the-js-target), D-2293).

Lists compare with `==` element by element and debug-print as `[1, 2]` (§3.13). `List<T>` satisfies `Compare` and `Show` when `T` does (§8.7, §8.8, D-064, D-136).

## Building

### `new`

```cheby
pub fn new<T>() -> List<T>
```

Returns the empty list, the same as `[]`. It names the element type where `[]` cannot, as in `list::new::<Int>()`.

- **Cost:** O(1), required (D-300).

```cheby
test "new is the empty list" {
  assert list::new::<Int>() == []
  assert list::length(list::new::<String>()) == 0
}
```

### `range`

```cheby
pub fn range(start: Int, end: Int) -> List<Int>
```

Returns the integers from `start` up to but not including `end`, in increasing order, and `[]` when `end <= start` (D-319). `range(0, n)` gives the indexes of an `n`-element list.

- **Cost:** O(n), where n is the length of the result. Informative.

```cheby
test "range excludes its end" {
  assert list::range(0, 4) == [0, 1, 2, 3]
  assert list::range(-2, 1) == [-2, -1, 0]
  assert list::range(3, 3) == []
  assert list::range(5, 1) == []
}
```

### `repeat`

```cheby
pub fn repeat<T>(item: T, times: Int) -> List<T>
```

Returns a list of `times` copies of `item`.

- **Clamps:** `times` below 0 to 0 (D-298).
- **Cost:** O(n), where n is `times`. Informative.

```cheby
test "repeat clamps its count" {
  let negative = 0 - 2
  assert list::repeat("ab", 3) == ["ab", "ab", "ab"]
  assert list::repeat("ab", 0) == []
  assert list::repeat("ab", negative) == []
}
```

## Size and access

### `length`

```cheby
pub fn length<T>(xs: List<T>) -> Int
```

Returns the number of elements in `xs` (D-301).

- **Cost:** O(1), required (D-300).

```cheby
test "length counts the elements" {
  assert list::length([7, 8, 9]) == 3
  assert list::length(list::new::<Int>()) == 0
}
```

### `is_empty`

```cheby
pub fn is_empty<T>(xs: List<T>) -> Bool
```

Tells whether `xs` has no elements.

- **Cost:** O(1), required (D-300).

```cheby
test "is_empty tells whether there are elements" {
  assert list::is_empty(list::new::<Int>())
  assert !list::is_empty([0])
}
```

### `get`

```cheby
pub fn get<T>(xs: List<T>, index: Int) -> Option<T>
```

Returns the element at `index`, counting from 0.

- **Fails:** `None` when `index` is outside `0` to `length - 1`, including negative indexes (D-318).
- **Cost:** O(log n), required (D-300).

```cheby
test "get reads by position" {
  assert list::get([10, 20, 30], 0) == Some(10)
  assert list::get([10, 20, 30], 2) == Some(30)
  assert list::get([10, 20, 30], 3) == None
  assert list::get([10, 20, 30], -1) == None
}
```

### `get_or`

```cheby
pub fn get_or<T>(xs: List<T>, index: Int, default: T) -> T
```

Returns the element at `index`, counting from 0, or `default` where `get` gives `None`, so a negative or past-the-end index gives `default` (D-318, D-1648).

- **Cost:** O(log n). Informative.

```cheby
test "get_or falls back outside the list" {
  assert list::get_or([10, 20, 30], 1, 0) == 20
  assert list::get_or([10, 20, 30], 3, 0) == 0
  assert list::get_or([10, 20, 30], -1, 0) == 0
  assert list::get_or(list::new::<String>(), 0, "none") == "none"
}
```

### `first`

```cheby
pub fn first<T>(xs: List<T>) -> Option<T>
```

Returns the first element of `xs`.

- **Fails:** `None` when `xs` is empty.
- **Cost:** O(log n), required (D-300).

```cheby
test "first reads the front" {
  assert list::first([1, 2, 3]) == Some(1)
  assert list::first(list::new::<Int>()) == None
}
```

### `last`

```cheby
pub fn last<T>(xs: List<T>) -> Option<T>
```

Returns the last element of `xs`.

- **Fails:** `None` when `xs` is empty.
- **Cost:** O(log n), required (D-300).

```cheby
test "last reads the back" {
  assert list::last([1, 2, 3]) == Some(3)
  assert list::last(list::new::<Int>()) == None
}
```

## Adding and updating

### `push`

```cheby
pub fn push<T>(xs: List<T>, item: T) -> List<T>
```

Returns `xs` with `item` added at the end, the same as `[..xs, item]`.

- **Cost:** O(log n), required (D-300). Amortized O(1) when `xs` is unique (§9.3), informative.

```cheby
test "push adds at the end" {
  assert list::push([1, 2], 3) == [1, 2, 3]
  assert list::fold([1, 2, 3], [], list::push) == [1, 2, 3]
}
```

### `prepend`

```cheby
pub fn prepend<T>(xs: List<T>, item: T) -> List<T>
```

Returns `xs` with `item` added at the front, the same as `[item, ..xs]`. The subject comes first, as in every function here (D-296).

- **Cost:** O(log n), required (D-300). Amortized O(1) when `xs` is unique (§9.3), informative.

```cheby
test "prepend adds at the front" {
  assert list::prepend([2, 3], 1) == [1, 2, 3]
  assert list::fold([1, 2, 3], [], list::prepend) == [3, 2, 1]
}
```

### `append`

```cheby
pub fn append<T>(xs: List<T>, other: List<T>) -> List<T>
```

Returns the elements of `xs` followed by those of `other`, the same as `[..xs, ..other]`. The name matches `bytes::append` (D-316).

- **Cost:** O(log n), where n is the combined length, required (D-300).

```cheby
test "append concatenates two lists" {
  assert list::append([1, 2], [3]) == [1, 2, 3]
  assert list::append([1], []) == [1]
}
```

### `set`

```cheby
pub fn set<T>(xs: List<T>, index: Int, item: T) -> List<T>
```

Returns `xs` with the element at `index` replaced by `item`. When `index` is outside `0` to `length - 1`, including a negative index, it returns `xs` unchanged (D-318).

- **Cost:** O(log n), required (D-300).

```cheby
test "set replaces one element" {
  assert list::set([1, 2, 3], 1, 20) == [1, 20, 3]
  assert list::set([1, 2, 3], 3, 40) == [1, 2, 3]
  assert list::set([1, 2, 3], -1, 0) == [1, 2, 3]
}
```

`set` stays total. A caller who needs to know checks `index < list::length(xs)` first (D-377).

## Slicing

### `slice`

```cheby
pub fn slice<T>(xs: List<T>, start: Int, end: Int) -> List<T>
```

Returns the elements from `start` up to but not including `end` (D-319), sharing structure with `xs`.

- **Clamps:** `start` and `end` to `0` to `length`. The result is `[]` when `end <= start` (D-298).
- **Cost:** O(log n), required (D-300).

```cheby
test "slice cuts out a range" {
  assert list::slice([0, 1, 2, 3, 4], 1, 3) == [1, 2]
  assert list::slice([0, 1, 2], 2, 10) == [2]
  assert list::slice([0, 1, 2], 2, 1) == []
}
```

`slice` clamps like `bytes::slice` and `string::slice`, so `slice(xs, a, b)` equals `take(drop(xs, a), b - a)` (D-375).

### `take`

```cheby
pub fn take<T>(xs: List<T>, amount: Int) -> List<T>
```

Returns the first `amount` elements of `xs`.

- **Clamps:** `amount` to `0` to `length`, so a negative count gives `[]` and a count past the end gives `xs` (D-298).
- **Cost:** O(log n), required (D-300).

```cheby
test "take keeps a prefix" {
  let negative = 0 - 1
  assert list::take([1, 2, 3], 2) == [1, 2]
  assert list::take([1, 2, 3], 10) == [1, 2, 3]
  assert list::take([1, 2, 3], negative) == []
}
```

### `drop`

```cheby
pub fn drop<T>(xs: List<T>, amount: Int) -> List<T>
```

Returns `xs` without its first `amount` elements.

- **Clamps:** `amount` to `0` to `length`, so a negative count gives `xs` and a count past the end gives `[]` (D-298).
- **Cost:** O(log n), required (D-300).

```cheby
test "drop removes a prefix" {
  let negative = 0 - 1
  assert list::drop([1, 2, 3], 2) == [3]
  assert list::drop([1, 2, 3], 10) == []
  assert list::drop([1, 2, 3], negative) == [1, 2, 3]
}
```

### `take_last`

```cheby
pub fn take_last<T>(xs: List<T>, amount: Int) -> List<T>
```

Returns the last `amount` elements of `xs`, sharing structure with `xs` (D-1653).

- **Clamps:** `amount` to `0` to `length`, as `take` does, so a negative count gives `[]` and a count past the end gives `xs` (D-298, D-303).
- **Cost:** O(log n). Informative.

```cheby
test "take_last keeps a suffix" {
  let negative = 0 - 1
  assert list::take_last([1, 2, 3], 2) == [2, 3]
  assert list::take_last([1, 2, 3], 10) == [1, 2, 3]
  assert list::take_last([1, 2, 3], 0) == []
  assert list::take_last([1, 2, 3], negative) == []
}
```

### `drop_last`

```cheby
pub fn drop_last<T>(xs: List<T>, amount: Int) -> List<T>
```

Returns `xs` without its last `amount` elements, so `drop_last(xs, 1)` is every element but the last (D-1653).

- **Clamps:** `amount` to `0` to `length`, as `drop` does, so a negative count gives `xs` and a count past the end gives `[]` (D-298, D-303).
- **Cost:** O(log n). Informative.

```cheby
test "drop_last removes a suffix" {
  let negative = 0 - 1
  assert list::drop_last([1, 2, 3], 1) == [1, 2]
  assert list::drop_last([1, 2, 3], 10) == []
  assert list::drop_last([1, 2, 3], 0) == [1, 2, 3]
  assert list::drop_last([1, 2, 3], negative) == [1, 2, 3]
}
```

`take_last` and `drop_last` count from the end, where `take` and `drop` count from the front, and `append(drop_last(xs, k), take_last(xs, k))` is `xs` for every `k`.

### `split_at`

```cheby
pub fn split_at<T>(xs: List<T>, amount: Int) -> (List<T>, List<T>)
```

Splits `xs` after its first `amount` elements, the same as `(take(xs, amount), drop(xs, amount))`.

- **Clamps:** `amount` to `0` to `length` (D-298).
- **Cost:** O(log n), required (D-300).

```cheby
test "split_at splits after a prefix" {
  assert list::split_at([1, 2, 3, 4], 1) == ([1], [2, 3, 4])
  assert list::split_at([1, 2], 5) == ([1, 2], [])
}
```

### `take_while`

```cheby
pub fn take_while<T>(xs: List<T>, keep: fn(T) -> Bool) -> List<T>
```

Returns the longest prefix of `xs` whose elements all satisfy `keep`. It calls `keep` front to back and stops calling it at the first element for which it returns `False`.

- **Cost:** O(p + log n), where p is the length of the prefix, plus the calls to `keep`. Informative.

```cheby
test "take_while keeps the matching prefix" {
  assert list::take_while([1, 2, 5, 1], fn(n) { n < 3 }) == [1, 2]
  assert list::take_while([5, 1], fn(n) { n < 3 }) == []
  assert list::take_while([1, 2], fn(n) { n < 3 }) == [1, 2]
  let stops = list::take_while([1, 5, 9], fn(n) {
    case n {
      9 => panic as "not reached"
      _ => n < 3
    }
  })
  assert stops == [1]
}
```

`take_while`, `drop_while` and `split_while` are written in Cheby: `position` finds the cut, and `take`, `drop` and `split_at` make it, so a list at its last use is cut in place (D-894, D-1084).

### `drop_while`

```cheby
pub fn drop_while<T>(xs: List<T>, keep: fn(T) -> Bool) -> List<T>
```

Returns `xs` without the longest prefix whose elements all satisfy `keep`. It calls `keep` front to back and stops calling it at the first element for which it returns `False`.

- **Cost:** O(p + log n), where p is the length of the prefix, plus the calls to `keep`. Informative.

```cheby
test "drop_while removes the matching prefix" {
  assert list::drop_while([1, 2, 5, 1], fn(n) { n < 3 }) == [5, 1]
  assert list::drop_while([5, 1], fn(n) { n < 3 }) == [5, 1]
  assert list::drop_while([1, 2], fn(n) { n < 3 }) == []
}
```

### `split_while`

```cheby
pub fn split_while<T>(xs: List<T>, keep: fn(T) -> Bool) -> (List<T>, List<T>)
```

Splits `xs` after the longest prefix whose elements all satisfy `keep`, the same as `(take_while(xs, keep), drop_while(xs, keep))`. It calls `keep` front to back and stops calling it at the first element for which it returns `False`, so `keep` is called once per element of the prefix and once more.

- **Cost:** O(p + log n), where p is the length of the prefix, plus the calls to `keep`. Informative.

```cheby
test "split_while splits after the matching prefix" {
  let is_digit = fn(c) { c >= "0" && c <= "9" }
  assert list::split_while(["4", "2", "+", "1"], is_digit) == (["4", "2"], ["+", "1"])
  assert list::split_while(["x"], is_digit) == ([], ["x"])
  assert list::split_while(list::new::<String>(), is_digit) == ([], [])
}
```

### `split_when`

```cheby
pub fn split_when<T>(xs: List<T>, is_separator: fn(T) -> Bool) -> List<List<T>>
```

Returns the runs of elements between the elements for which `is_separator` returns `True`, in order. The separators are left out, and so are empty runs, so separators at either end or next to each other add nothing, and `split_when([], f)` is `[]` (D-1652). It calls `is_separator` once per element, front to back.

- **Cost:** O(n), plus the calls to `is_separator`. Informative.

```cheby
test "split_when drops the separators and empty runs" {
  let is_zero = fn(n) { n == 0 }
  assert list::split_when([1, 0, 0, 2, 0], is_zero) == [[1], [2]]
  assert list::split_when([0, 1, 2, 0, 3], is_zero) == [[1, 2], [3]]
  assert list::split_when([1, 2], is_zero) == [[1, 2]]
  assert list::split_when([0, 0], is_zero) == []
  assert list::split_when(list::new::<Int>(), is_zero) == []
}
```

`string::split` keeps empty parts instead, because `string::join` is its exact inverse (D-1652).

## Searching

### `contains`

```cheby
pub fn contains<T>(xs: List<T>, item: T) -> Bool
```

Tells whether some element of `xs` is `==` to `item`. It stops at the first match.

- **Cost:** O(n). Informative.

```cheby
test "contains looks for an equal element" {
  assert list::contains(["a", "b"], "b")
  assert !list::contains([1, 2], 3)
}
```

### `find`

```cheby
pub fn find<T>(xs: List<T>, predicate: fn(T) -> Bool) -> Option<T>
```

Returns the first element for which `predicate` returns `True`. It stops calling `predicate` at that element.

- **Fails:** `None` when no element matches.
- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "find returns the first match" {
  assert list::find([1, 4, 9], fn(n) { n > 3 }) == Some(4)
  assert list::find([1, 4, 9], fn(n) { n > 10 }) == None
  let stops = list::find([1, 2, 3], fn(n) {
    case n {
      3 => panic as "not reached"
      _ => n == 2
    }
  })
  assert stops == Some(2)
}
```

### `find_map`

```cheby
pub fn find_map<T, U>(xs: List<T>, f: fn(T) -> Option<U>) -> Option<U>
```

Calls `f` on the elements front to back and returns the first `Some` that it returns. It stops calling `f` at that element.

- **Fails:** `None` when `f` returns `None` for every element.
- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "find_map returns the first Some" {
  let parsed = fn(text) {
    case int::parse(text) {
      Ok(n) => Some(n)
      Err(_) => None
    }
  }
  assert list::find_map(["a", "12", "7"], parsed) == Some(12)
  assert list::find_map(["a", "b"], parsed) == None
  let stops = list::find_map([1, 2, 3], fn(n) {
    case n {
      3 => panic as "not reached"
      2 => Some(n * 10)
      _ => None
    }
  })
  assert stops == Some(20)
}
```

The callback returns `Option`, as `filter_map`'s does (D-379). `list::first(list::filter_map(xs, f))` gives the same answer, but calls `f` on every element and builds a list (D-1081).

### `position`

```cheby
pub fn position<T>(xs: List<T>, predicate: fn(T) -> Bool) -> Option<Int>
```

Returns the index of the first element for which `predicate` returns `True`. It stops calling `predicate` at that element.

- **Fails:** `None` when no element matches.
- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "position returns the index of the first match" {
  assert list::position(["a", "b", "c", "b"], fn(s) { s == "b" }) == Some(1)
  assert list::position(["a"], fn(s) { s == "z" }) == None
}
```

There is no `index_of`, because `position(xs, fn(x) { x == item })` covers it (D-378).

### `any`

```cheby
pub fn any<T>(xs: List<T>, predicate: fn(T) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for some element. It stops at the first such element, and is `False` for `[]`.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "any stops at the first match" {
  assert list::any([1, 2, 3], fn(n) {
    case n {
      3 => panic as "not reached"
      _ => n == 2
    }
  })
  assert !list::any([1, 2], fn(n) { n > 5 })
  assert !list::any(list::new::<Int>(), fn(n) { n > 5 })
}
```

### `all`

```cheby
pub fn all<T>(xs: List<T>, predicate: fn(T) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for every element. It stops at the first element for which it returns `False`, and is `True` for `[]`.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "all needs every element to match" {
  assert list::all([2, 4], fn(n) { n % 2 == 0 })
  assert !list::all([2, 3, 4], fn(n) { n % 2 == 0 })
  assert list::all(list::new::<Int>(), fn(n) { n > 5 })
}
```

### `count`

```cheby
pub fn count<T>(xs: List<T>, predicate: fn(T) -> Bool) -> Int
```

Returns the number of elements for which `predicate` returns `True`.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "count counts the matches" {
  assert list::count([1, 2, 3, 4], fn(n) { n % 2 == 0 }) == 2
  assert list::count(["a"], fn(s) { s == "b" }) == 0
}
```

## Transforming

### `map`

```cheby
pub fn map<T, U>(xs: List<T>, f: fn(T) -> U) -> List<U>
```

Returns the results of calling `f` on each element, in order.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "map transforms every element" {
  assert list::map([1, 2, 3], fn(n) { n * 10 }) == [10, 20, 30]
  assert list::map(["a", "bc"], string::length) == [1, 2]
}
```

### `filter`

```cheby
pub fn filter<T>(xs: List<T>, keep: fn(T) -> Bool) -> List<T>
```

Returns the elements for which `keep` returns `True`, in order.

- **Cost:** O(n), plus the calls to `keep`. Informative.

```cheby
test "filter keeps the matching elements" {
  assert list::filter([1, 2, 3, 4], fn(n) { n % 2 == 0 }) == [2, 4]
  assert list::filter(["a", ""], fn(s) { s != "" }) == ["a"]
}
```

### `filter_map`

```cheby
pub fn filter_map<T, U>(xs: List<T>, f: fn(T) -> Option<U>) -> List<U>
```

Calls `f` on each element and returns the values of the `Some` results, in order.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "filter_map keeps the Some results" {
  assert list::filter_map([0, 2, 5], list::get(["a", "b", "c"], _)) == ["a", "c"]
  assert list::filter_map(["1", "x", "3"], fn(text) { result::to_option(int::parse(text)) }) == [
    1,
    3,
  ]
}
```

The callback returns `Option`, as `get` and `find` do (D-379). A function that returns a `Result`, such as `int::parse`, is passed through `result::to_option`.

### `flat_map`

```cheby
pub fn flat_map<T, U>(xs: List<T>, f: fn(T) -> List<U>) -> List<U>
```

Calls `f` on each element and concatenates the resulting lists, in order.

- **Cost:** O(n log m), where m is the length of the result, plus the calls to `f`. Informative.

```cheby
test "flat_map concatenates the results" {
  assert list::flat_map([1, 2], fn(n) { [n, n * 10] }) == [1, 10, 2, 20]
  assert list::flat_map([1, 2], fn(_) { list::new::<Int>() }) == []
}
```

### `flatten`

```cheby
pub fn flatten<T>(lists: List<List<T>>) -> List<T>
```

Concatenates the lists in `lists`, in order.

- **Cost:** O(n log m), where m is the length of the result. Informative.

```cheby
test "flatten concatenates a list of lists" {
  assert list::flatten([[1], [], [2, 3]]) == [1, 2, 3]
  assert list::flatten(list::new::<List<Int>>()) == []
}
```

### `reverse`

```cheby
pub fn reverse<T>(xs: List<T>) -> List<T>
```

Returns the elements of `xs` in the opposite order.

- **Cost:** O(n). Informative.

```cheby
test "reverse flips the order" {
  assert list::reverse([1, 2, 3]) == [3, 2, 1]
  assert list::reverse(list::new::<Int>()) == []
}
```

### `unique`

```cheby
pub fn unique<T>(xs: List<T>) -> List<T>
```

Returns `xs` without repeated elements, keeping the first of each group of `==` elements, in order. Elements are hashed, like `Set` elements (§3.13), so an element that holds a function value or a handle panics (D-233).

- **Cost:** O(n log n), effectively O(n). Informative.

_Note:_ when no element repeats, the reference implementation returns `xs` itself instead of a copy (D-589).

```cheby
test "unique keeps the first of each element" {
  assert list::unique([3, 1, 3, 2, 1]) == [3, 1, 2]
  assert list::unique(["a", "a"]) == ["a"]
}
```

### `partition`

```cheby
pub fn partition<T>(xs: List<T>, keep: fn(T) -> Bool) -> (List<T>, List<T>)
```

Splits `xs` into the elements for which `keep` returns `True` and the others, each in their original order.

- **Cost:** O(n), plus the calls to `keep`. Informative.

```cheby
test "partition splits by a predicate" {
  assert list::partition([1, 2, 3, 4], fn(n) { n > 2 }) == ([3, 4], [1, 2])
  assert list::partition([1], fn(n) { n > 2 }) == ([], [1])
}
```

### `enumerate`

```cheby
pub fn enumerate<T>(xs: List<T>) -> List<(Int, T)>
```

Pairs each element with its index, counting from 0.

- **Cost:** O(n). Informative.

```cheby
test "enumerate pairs elements with their indexes" {
  assert list::enumerate(["a", "b"]) == [(0, "a"), (1, "b")]
  let labels = list::map(list::enumerate(["x", "y"]), fn((index, name)) { "{index}:{name}" })
  assert labels == ["0:x", "1:y"]
}
```

`enumerate` works with every other list function, so there are no indexed copies such as Gleam's `index_map` (D-380).

### `zip`

```cheby
pub fn zip<T, U>(xs: List<T>, other: List<U>) -> List<(T, U)>
```

Pairs the elements of `xs` and `other` by position. When one list is longer, its extra elements are left out.

- **Cost:** O(n), where n is the length of the shorter list. Informative.

```cheby
test "zip pairs by position" {
  assert list::zip([1, 2, 3], ["a", "b"]) == [(1, "a"), (2, "b")]
  assert list::zip([1], list::new::<String>()) == []
}
```

### `unzip`

```cheby
pub fn unzip<T, U>(items: List<(T, U)>) -> (List<T>, List<U>)
```

Splits a list of pairs into the list of first elements and the list of second elements, each in order.

- **Cost:** O(n). Informative.

```cheby
test "unzip splits pairs" {
  assert list::unzip([(1, "a"), (2, "b")]) == ([1, 2], ["a", "b"])
}
```

## Folding and visiting

### `fold`

```cheby
pub fn fold<T, A>(xs: List<T>, initial: A, f: fn(A, T) -> A) -> A
```

Combines the elements from front to back: it calls `f` with `initial` and the first element, then with that result and the second element, and so on, and returns the last result, or `initial` for `[]`.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "fold combines from the front" {
  assert list::fold([1, 2, 3], 0, int::add) == 6
  assert list::fold(["a", "b", "c"], "", fn(text, s) { text + s }) == "abc"
}
```

### `scan`

```cheby
pub fn scan<T, A>(xs: List<T>, initial: A, f: fn(A, T) -> A) -> List<A>
```

Returns the value of the fold after each element: the result of calling `f` with `initial` and the first element, then with that result and the second element, and so on. The result is as long as `xs` and does not start with `initial`, so for a non-empty `xs` its last element is `fold(xs, initial, f)` (D-1651).

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "scan keeps every running value" {
  assert list::scan([1, 2, 3], 0, int::add) == [1, 3, 6]
  assert list::scan(["a", "b", "c"], "", fn(text, s) { text + s }) == ["a", "ab", "abc"]
  assert list::scan(list::new::<Int>(), 0, int::add) == []
}
```

The result stays aligned with `xs`, as Gleam's and F#'s `scan` do. `[initial, ..scan(xs, initial, f)]` gives the longer list of Haskell's `scanl` (D-1651).

### `try_fold`

```cheby
pub fn try_fold<T, A, E>(xs: List<T>, initial: A, f: fn(A, T) -> Result<A, E>) -> Result<A, E>
```

Combines the elements from front to back like `fold`, with a callback that can fail. It calls `f` with `initial` and the first element, and while `f` returns `Ok`, with the value inside and the next element. It stops calling `f` at the first `Err` and returns that `Err`. Otherwise it returns `Ok` of the last result, which is `Ok(initial)` for `[]` (D-1080).

- **Fails:** the first `Err` that `f` returns.
- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "try_fold stops at the first error" {
  fn total(texts: List<String>) -> Result<Int, Nil> {
    use running, text <- list::try_fold(texts, 0)
    case int::parse(text) {
      Ok(n) => Ok(running + n)
      Err(Nil) => Err(Nil)
    }
  }
  assert total(["1", "2", "3"]) == Ok(6)
  assert total(["1", "x", "3"]) == Err(Nil)
  assert total([]) == Ok(0)
  let stops = list::try_fold([1, 2, 3], 0, fn(running, n) {
    case n {
      3 => panic as "not reached"
      2 => Err("stopped after {running}")
      _ => Ok(running + n)
    }
  })
  assert stops == Err("stopped after 1")
}
```

The callback comes last, so `use` reads like a loop body, and inside it `use … <- result::try(…)` chains the steps that can fail. A search stops with its answer as `Err(answer)`. `find`, `find_map`, `any` and `all` cover the common searches without that (D-1080).

### `try_map`

```cheby
pub fn try_map<T, U, E>(xs: List<T>, f: fn(T) -> Result<U, E>) -> Result<List<U>, E>
```

Calls `f` on each element, front to back, and returns `Ok` of the results in order. It stops calling `f` at the first `Err` and returns that `Err`.

- **Fails:** the first `Err` that `f` returns.
- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "try_map stops at the first error" {
  assert list::try_map(["1", "2"], int::parse) == Ok([1, 2])
  assert list::try_map(["1", "two", "x"], int::parse) == Err(Nil)
  let stops = list::try_map([1, 2, 3], fn(n) {
    case n {
      3 => panic as "not reached"
      2 => Err("two")
      _ => Ok(n)
    }
  })
  assert stops == Err("two")
}
```

`result::all(list::map(xs, f))` gives the same answer, but keeps calling `f` after the first `Err`, so the effects of the later calls still happen (D-354, D-1081).

### `try_each`

```cheby
pub fn try_each<T, E>(xs: List<T>, f: fn(T) -> Result<Nil, E>) -> Result<Nil, E>
```

Calls `f` on each element, front to back, for its effects, and returns `Ok(Nil)`. It stops calling `f` at the first `Err` and returns that `Err`.

- **Fails:** the first `Err` that `f` returns.
- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "try_each stops at the first error" {
  let positive = fn(n) {
    case n > 0 {
      True => Ok(Nil)
      False => Err(n)
    }
  }
  assert list::try_each([1, 2], positive) == Ok(Nil)
  assert list::try_each([1, -2, -3], positive) == Err(-2)
  assert list::try_each([], positive) == Ok(Nil)
  let stops = list::try_each([1, 2, 3], fn(n) {
    case n {
      3 => panic as "not reached"
      2 => Err(n)
      _ => Ok(Nil)
    }
  })
  assert stops == Err(2)
}
```

`try_fold`, `try_map` and `try_each` match `Ok` and `Err` with `case` in their bodies, because `std::result` imports `std::list` (D-145). Each is tail-recursive (D-1081).

### `sum`

```cheby
pub fn sum<T: Add>(xs: List<T>, zero: T) -> T
```

Adds the elements to `zero`, front to back, so the result for `[]` is `zero` (D-381, D-406). An interface function cannot return `Self` without taking one (D-209), so the caller supplies the starting value.

- **Panics:** where `+` on `T` panics, such as `Int` overflow (D-025).
- **Cost:** O(n), plus the calls to `add`. Informative.

```cheby
test "sum adds to the starting value" {
  assert list::sum([1, 2, 3], 0) == 6
  assert list::sum([0.5, 0.25], 0.0) == 0.75
  assert list::sum([], 0) == 0
}
```

### `product`

```cheby
pub fn product<T: Mul>(xs: List<T>, one: T) -> T
```

Multiplies `one` by the elements, front to back, so the result for `[]` is `one` (D-381, D-406).

- **Panics:** where `*` on `T` panics, such as `Int` overflow (D-025).
- **Cost:** O(n), plus the calls to `mul`. Informative.

```cheby
test "product multiplies from the starting value" {
  assert list::product([2, 3, 4], 1) == 24
  assert list::product([], 1) == 1
}
```

### `max`

```cheby
pub fn max<T: Compare>(xs: List<T>) -> Option<T>
```

Returns the largest element by `compare`, or `None` for `[]` (D-407). Among elements that compare `Equal`, it returns the last, so `max` of a stably sorted list is its last element (D-408).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `compare`. Informative.

```cheby
test "max finds the largest element" {
  assert list::max([3, 9, 2]) == Some(9)
  assert list::max(["pear", "apple"]) == Some("pear")
  let empty: List<Int> = []
  assert list::max(empty) == None
}
```

### `min`

```cheby
pub fn min<T: Compare>(xs: List<T>) -> Option<T>
```

Returns the smallest element by `compare`, or `None` for `[]` (D-407). Among elements that compare `Equal`, it returns the first, so `min` of a stably sorted list is its first element (D-408).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `compare`. Informative.

```cheby
test "min finds the smallest element" {
  assert list::min([3, 9, 2]) == Some(2)
  let empty: List<String> = []
  assert list::min(empty) == None
}
```

### `max_with`

```cheby
pub fn max_with<T>(xs: List<T>, by: fn(T, T) -> Order) -> Option<T>
```

Returns the largest element in the order of `by`, or `None` for `[]`, as `sort_with` takes a comparison function (D-409). Among elements that compare `Equal`, it returns the last (D-408).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `by`. Informative.

```cheby
test "max_with returns the last of equal elements" {
  let by_count = fn((_, a), (_, b)) { int::compare(a, b) }
  assert list::max_with([("a", 2), ("b", 5), ("c", 5)], by_count) == Some(("c", 5))
}
```

### `min_with`

```cheby
pub fn min_with<T>(xs: List<T>, by: fn(T, T) -> Order) -> Option<T>
```

Returns the smallest element in the order of `by`, or `None` for `[]` (D-409). Among elements that compare `Equal`, it returns the first (D-408).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `by`. Informative.

```cheby
test "min_with returns the first of equal elements" {
  let by_count = fn((_, a), (_, b)) { int::compare(a, b) }
  assert list::min_with([("a", 2), ("b", 1), ("c", 1)], by_count) == Some(("b", 1))
}
```

### `max_index`

```cheby
pub fn max_index<T: Compare>(xs: List<T>) -> Option<Int>
```

Returns the index of the element that `max` returns, or `None` for `[]`. Among elements that compare `Equal`, it is the index of the last, as `max` returns the last, so `get` at that index gives what `max` gives (D-408, D-1655).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `compare`. Informative.

```cheby
test "max_index finds the last of the largest elements" {
  assert list::max_index([3, 9, 2, 9, 1]) == Some(3)
  assert list::max_index(["pear", "apple"]) == Some(0)
  assert list::max_index(list::new::<Int>()) == None
}
```

### `min_index`

```cheby
pub fn min_index<T: Compare>(xs: List<T>) -> Option<Int>
```

Returns the index of the element that `min` returns, or `None` for `[]`. Among elements that compare `Equal`, it is the index of the first, as `min` returns the first (D-408, D-1655).

- **Fails:** `None` for `[]`.
- **Cost:** O(n), plus the calls to `compare`. Informative.

```cheby
test "min_index finds the first of the smallest elements" {
  assert list::min_index([3, 1, 2, 1]) == Some(1)
  assert list::min_index(["pear", "apple"]) == Some(1)
  assert list::min_index(list::new::<Int>()) == None
}
```

### `fold_right`

```cheby
pub fn fold_right<T, A>(xs: List<T>, initial: A, f: fn(A, T) -> A) -> A
```

Combines the elements from back to front, like `fold` on the reversed list. The callback takes its arguments in the same order as `fold`'s, as in Gleam.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "fold_right combines from the back" {
  assert list::fold_right(["a", "b", "c"], "", fn(text, s) { text + s }) == "cba"
  assert list::fold_right([1, 2], [], list::push) == [2, 1]
}
```

### `each`

```cheby
pub fn each<T>(xs: List<T>, f: fn(T))
```

Calls `f` on each element, front to back, for its effects.

- **Cost:** O(n), plus the calls to `f`. Informative.

```cheby
test "each visits every element" {
  list::each([1, 2, 3], fn(n) { assert n > 0 })
}
```

## Windows, columns and combinations

### `windows`

```cheby
pub fn windows<T>(xs: List<T>, n: Int) -> List<List<T>>
  requires n >= 1
```

Returns every run of `n` adjacent elements of `xs`, in order, and `[]` when `n` exceeds the length of `xs` (D-1607).

- **Requires:** `n >= 1` (D-2341).
- **Panics:** when `n` is below 1.
- **Cost:** O(m log n) for m windows, which share `xs`'s tree as slices do. Informative.

```cheby
test "windows slides over adjacent elements" {
  assert list::windows([1, 2, 3, 4], 2) == [[1, 2], [2, 3], [3, 4]]
  assert list::windows([1, 2, 3], 3) == [[1, 2, 3]]
  assert list::windows([1, 2, 3], 4) == []
  assert list::windows(list::new::<Int>(), 1) == []
}
```

### `chunks`

```cheby
pub fn chunks<T>(xs: List<T>, n: Int) -> List<List<T>>
  requires n >= 1
```

Returns `xs` cut into runs of `n` elements from the front. The last run holds what is left, so it may be shorter, and `chunks([], n)` is `[]` (D-1607).

- **Requires:** `n >= 1` (D-2341).
- **Panics:** when `n` is below 1.
- **Cost:** O(m log n) for m chunks. Informative.

```cheby
test "chunks cuts from the front" {
  assert list::chunks([1, 2, 3, 4, 5], 2) == [[1, 2], [3, 4], [5]]
  assert list::chunks([1, 2, 3, 4], 2) == [[1, 2], [3, 4]]
  assert list::chunks([1, 2], 5) == [[1, 2]]
  assert list::chunks(list::new::<Int>(), 3) == []
}
```

### `transpose`

```cheby
pub fn transpose<T>(rows: List<List<T>>) -> List<List<T>>
```

Returns the columns of `rows`. Row `i` of the result holds element `i` of each row that has one, in row order, so a missing cell is skipped, and the result has as many rows as the longest row has elements (D-1608).

- **Cost:** O(w · r log n) for r rows of at most w elements. Informative.

```cheby
test "transpose turns rows into columns" {
  assert list::transpose([[1, 2, 3], [4, 5, 6]]) == [[1, 4], [2, 5], [3, 6]]
  assert list::transpose([[1, 2, 3], [4]]) == [[1, 4], [2], [3]]
  assert list::transpose([[1], [], [2, 3]]) == [[1, 2], [3]]
  assert list::transpose(list::new::<List<Int>>()) == []
  assert list::transpose([list::new::<Int>()]) == []
}
```

### `pairs`

```cheby
pub fn pairs<T>(xs: List<T>) -> List<(T, T)>
```

Returns every pair `(xs[i], xs[j])` with `i < j`, ordered by `i` and then by `j`. Equal elements are not merged (D-1609).

- **Cost:** O(n²). Informative.

```cheby
test "pairs lists every pair once" {
  assert list::pairs([1, 2, 3]) == [(1, 2), (1, 3), (2, 3)]
  assert list::pairs([7, 7]) == [(7, 7)]
  assert list::pairs([1]) == []
  assert list::pairs(list::new::<Int>()) == []
}
```

### `combinations`

```cheby
pub fn combinations<T>(xs: List<T>, k: Int) -> List<List<T>>
  requires k >= 0
```

Returns every choice of `k` elements of `xs`, each keeping the order of `xs`, in lexicographic order of the chosen positions, as Python's `itertools.combinations` does. Equal elements are not merged. `combinations(xs, 0)` is `[[]]`, and a `k` beyond the length of `xs` gives `[]` (D-1609).

- **Requires:** `k >= 0` (D-2341).
- **Panics:** when `k` is negative.
- **Cost:** O(k) for each of the C(n, k) results. Informative.

```cheby
test "combinations chooses k elements in order" {
  assert list::combinations([1, 2, 3], 2) == [[1, 2], [1, 3], [2, 3]]
  assert list::combinations([1, 2, 3, 4], 3) == [[1, 2, 3], [1, 2, 4], [1, 3, 4], [2, 3, 4]]
  assert list::combinations([1, 2], 0) == [[]]
  assert list::combinations([1, 2], 3) == []
  assert list::combinations([5, 5], 1) == [[5], [5]]
}
```

### `permutations`

```cheby
pub fn permutations<T>(xs: List<T>) -> List<List<T>>
```

Returns every ordering of `xs`, in lexicographic order of the positions, as Python's `itertools.permutations` does. Equal elements are not merged, so a list of n elements gives n! results, and `permutations([])` is `[[]]` (D-1609).

- **Cost:** O(n log n) for each of the n! results. Informative.

```cheby
test "permutations lists every ordering" {
  assert list::permutations([1, 2, 3]) == [
    [1, 2, 3],
    [1, 3, 2],
    [2, 1, 3],
    [2, 3, 1],
    [3, 1, 2],
    [3, 2, 1],
  ]
  assert list::permutations([1]) == [[1]]
  assert list::permutations(list::new::<Int>()) == [[]]
  assert list::length(list::permutations([4, 4])) == 2
}
```

## Sorting and comparing

### `sort`

```cheby
pub fn sort<T: Compare>(xs: List<T>) -> List<T>
```

Returns the elements of `xs` in increasing order by `T`'s `compare` (D-335). The sort is stable: elements that compare `Equal` keep their order (D-299).

- **Cost:** O(n log n) calls to `compare`. Informative.

```cheby
test "sort orders by compare" {
  assert list::sort([3, 1, 2]) == [1, 2, 3]
  assert list::sort(["pear", "apple"]) == ["apple", "pear"]
  assert list::sort([(2, "b"), (1, "z"), (2, "a")]) == [(1, "z"), (2, "a"), (2, "b")]
}
```

### `sort_with`

```cheby
pub fn sort_with<T>(xs: List<T>, by: fn(T, T) -> Order) -> List<T>
```

Returns the elements of `xs` in the increasing order of `by`, where `Less` means the first argument goes first (D-335). The sort is stable (D-299).

It is a bottom-up merge sort, and every target runs this algorithm, so a `by` that is not a consistent order gives the same list everywhere and sees the same calls in the same order (D-1448). Each element starts as a run of one. Each round merges the runs in adjacent pairs, front to back, and a last run without a partner waits for the next round, until one run is left. A merge calls `by` with the front elements of its left and right runs, takes the right one when the result is `Greater` and the left one otherwise, and copies the rest of either run once the other is empty. The runtime runs the sort one comparison at a time: it names the next pair, the caller's code calls `by` and hands back the answer, so no runtime frame is under a call of `by` (D-1448, D-1787).

- **Cost:** O(n log n) calls to `by`. Informative.

```cheby
test "sort_with is stable" {
  let by_length = fn(a: String, b: String) { int::compare(string::length(a), string::length(b)) }
  assert list::sort_with(["bb", "a", "cc", "d"], by_length) == ["a", "d", "bb", "cc"]
  assert list::sort_with([1, 3, 2], fn(a, b) { int::compare(b, a) }) == [3, 2, 1]
}
```

```cheby
test "sort_with merges in the same order for any comparison" {
  assert list::sort_with([1, 2, 3, 4, 5], fn(_, _) { Greater }) == [5, 4, 3, 2, 1]
  assert list::sort_with([1, 2, 3, 4, 5, 6], fn(_, _) { Greater }) == [6, 5, 4, 3, 2, 1]
  assert list::sort_with([3, 1, 2], fn(_, _) { Less }) == [3, 1, 2]
  assert list::sort_with(list::new::<Int>(), fn(_, _) { Greater }) == []
  let mixed = list::sort_with(list::range(0, 13), fn(x, y) {
    case (x * 7 + y * 3) % 5 {
      0 => Greater
      1 => Equal
      _ => Less
    }
  })
  assert mixed == [0, 1, 2, 8, 3, 9, 4, 10, 5, 11, 6, 12, 7]
}
```

### `compare`

```cheby
pub fn compare<T: Compare>(a: List<T>, b: List<T>) -> Order
```

Compares two lists lexicographically: the first pair of elements that differ decides, and a list that is a prefix of the other comes first (D-136). It makes `List<T>` satisfy `Compare` when `T` does (§8.7, D-064).

- **Cost:** O(n), where n is the length of the shorter list, plus the calls to `T`'s `compare`. Informative.

```cheby
test "lists compare lexicographically" {
  assert list::compare([1, 2], [1, 3]) == Less
  assert list::compare([1, 2], [1, 2, 0]) == Less
  assert list::compare(["b"], ["a", "z"]) == Greater
  assert list::compare([1], [1]) == Equal
  assert [2] > [1, 9]
}
```

## Text

### `show`

```cheby
pub fn show<T: Show>(xs: List<T>) -> String
```

Makes `List<T>` satisfy `Show` when `T` does (§8.8, D-064). The text follows D-355: `[`, the `show` of each element separated by `, `, and `]`.

- **Cost:** O(n), plus the `show` of each element. Informative.

```cheby
test "a list shows its elements" {
  let numbers = [1, 2]
  let words = ["a", "b"]
  assert "{numbers}" == "[1, 2]"
  assert list::show(words) == "[a, b]"
  assert list::show(list::new::<Int>()) == "[]"
}
```
