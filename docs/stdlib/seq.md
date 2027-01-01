# `std::seq`

Lazy sequences: elements that are computed when something asks for them, one at a time (D-3278). They are for sequences without end, for stopping early across several stages, for ranges that build no list, and for streams such as the lines of a file. `std::list` stays eager, and a pipeline enters and leaves laziness by name, with [`from_list`](#from_list) and [`to_list`](#to_list).

```cheby
pub type Seq<T>
```

`Seq` is opaque.

- **Order.** Making a sequence and adding a stage call nothing. A function under [Ends](#ends) asks for one element at a time, and each element passes through every stage before the next one is computed. So the callbacks of the stages interleave, where the functions of `std::list` finish one stage before the next. Nothing is computed ahead (D-3279).
- **Using a sequence twice.** A sequence is a recipe: its callbacks run again on each use. Use [`to_list`](#to_list) or [`remember`](#remember) for one whose callbacks cost much or have effects. A sequence made by [`from_reads`](#from_reads) remembers its elements by itself, since a read cannot be repeated (D-3280, ADR-0117).
- **Names.** A function with the name of one of `std::list` gives the same elements, with the same clamps and `requires` clauses, so changing the module moves a pipeline (D-3281). What needs the whole sequence, such as `sort`, `reverse` and `max`, is not here: call `to_list` first.
- **Sequences without end.** `iterate` and `cycle` do not end, and `unfold` and `from_reads` need not. `fold`, `each` and `to_list` do not return for such a sequence, and neither does a `filter` that finds no further element. `take`, `take_while`, `find` and the functions with `try_` stop early.
- **Fibers.** A sequence may be sent to another fiber. Two fibers that use one sequence each run its callbacks, unless it remembers.
- **Equality, hashing and printing.** `==` and hashing panic when they reach a `Seq`, as for a function, and the compiler warns where it knows the type (W0011). A `Seq` debug-prints as `<Seq>`. Compare the lists that `to_list` gives (D-3284).
- **Constants.** No constant may hold a `Seq`. One may be computed with sequences, but not with those that remember (D-3284, §4.5).
- **Property tests.** A sequence that remembers is a handle, so one made outside a case of a property panics when the case uses it ([§10.12](../spec/10-concurrency.md)) (D-2055, D-3288).
- **Interfaces.** `Seq<T>` satisfies neither `Show` nor `Compare`.
- **Costs.** Making a sequence and adding a stage take O(1) time. An end takes O(n) calls for the n elements it computes, and holds none of them. A remembered element costs several allocations and a lock, so `remember` is for elements that cost more than that. A pipeline of cheap steps over a list that exists already can be somewhat slower than with `std::list` (D-3286). All of this is informative. No function needs stack for each element, but each stage needs some, so a program should not build a sequence of many thousand nested stages.

## Sources

### `from_list`

```cheby
pub fn from_list<T>(xs: List<T>) -> Seq<T>
```

Returns the elements of `xs`, in order. It is how a pipeline leaves [`std::list`](list.md) (D-3281).

- **Cost:** O(1). Informative.

```cheby
test "from_list gives the elements of a list" {
  assert seq::to_list(seq::from_list([1, 2, 3])) == [1, 2, 3]
  let s = seq::from_list(["a"])
  assert "{s:?}" == "<Seq>"
}
```

### `range`

```cheby
pub fn range(start: Int, end: Int) -> Seq<Int>
```

Returns the integers from `start` up to but not including `end`, and none when `end <= start`, as [`list::range`](list.md#range) does, without a list of them (D-319, D-3281).

```cheby
test "range builds no list" {
  assert seq::to_list(seq::range(0, 4)) == [0, 1, 2, 3]
  assert seq::to_list(seq::range(5, 1)) == []
  assert seq::find(seq::range(0, 1_000_000_000), fn(n) { n * n > 50 }) == Some(8)
}
```

### `repeat`

```cheby
pub fn repeat<T>(item: T, times: Int) -> Seq<T>
```

Returns `times` copies of `item` (D-3281).

- **Clamps:** a negative `times` counts as 0 (D-298).

```cheby
test "repeat gives copies" {
  assert seq::to_list(seq::repeat("ab", 3)) == ["ab", "ab", "ab"]
  assert seq::to_list(seq::repeat("ab", 0)) == []
}
```

### `iterate`

```cheby
pub fn iterate<T>(first: T, f: fn(T) -> T) -> Seq<T>
```

Returns `first`, then `f(first)`, then `f` of that, and so on without end (D-3281). `f` is called when the element it gives is asked for, so `seq::take(seq::iterate(first, f), n)` calls it `n - 1` times.

```cheby
test "iterate has no end" {
  let powers = seq::iterate(1, fn(n) { n * 2 })
  assert powers |> seq::take(_, 5) |> seq::to_list == [1, 2, 4, 8, 16]
}
```

### `unfold`

```cheby
pub fn unfold<T, A>(initial: A, f: fn(A) -> Option<(T, A)>) -> Seq<T>
```

Returns the elements that `f` makes from a state (D-3281). `f` is called with `initial` first. `Some((item, state))` gives the element `item`, and `f` is called with `state` for the next one. `None` ends the sequence.

```cheby
test "unfold makes elements from a state" {
  let digits = seq::unfold(1_204, fn(n) {
    case n {
      0 => None
      _ => Some((n % 10, n / 10))
    }
  })
  assert seq::to_list(digits) == [4, 0, 2, 1]
}
```

### `cycle`

```cheby
pub fn cycle<T>(s: Seq<T>) -> Seq<T>
```

Returns the elements of `s` again and again, without end (D-3281). It runs `s` again each time, so the callbacks of `s` run again too. It is empty when `s` is.

```cheby
test "cycle starts again" {
  let turns = seq::cycle(seq::from_list(["x", "o"]))
  assert turns |> seq::take(_, 5) |> seq::to_list == ["x", "o", "x", "o", "x"]
  assert seq::to_list(seq::cycle(seq::range(0, 0))) == []
}
```

### `from_reads`

```cheby
pub fn from_reads<T, E>(read: fn() -> Result<Option<T>, E>) -> Seq<Result<T, E>>
```

Returns the elements that `read` gives, which is called once for each (D-3282):

- `Ok(Some(item))` is the element `Ok(item)`.
- `Ok(None)` is the end.
- `Err(reason)` is the element `Err(reason)`, and the sequence ends after it.

`read` has the shape of `io::read_line`, and `file::read_line`, `file::read_bytes`, `process::read_line`, `process::read_bytes` and `net::read_bytes` fit inside a closure. The sequence remembers its elements, as [`remember`](#remember) says, so a line is never read twice (D-3280). [`try_fold`](#try_fold) with `result::try` stops at a failed read.

A sequence over a file that [`file::with_open`](file.md#with_open) opened is used inside its callback. Afterwards the file is closed, so the next element that was not read yet is an `Err` for which `io::is_closed` holds (D-993).

A cancellation does not lose what `read` has returned. What `read` itself does after its own read can: a `read` that receives or reads and then calls another function can be cancelled at that call.

```cheby
test "from_reads ends after an error and reads once" {
  let (tx, rx) = channel::new::<Int>(3)
  let assert Ok(Nil) = channel::send_all(tx, [1, 2, 3])
  let numbers = seq::from_reads(fn() {
    case channel::receive(rx) {
      Ok(3) => Err("three")
      Ok(n) => Ok(Some(n))
      Err(Nil) => Ok(None)
    }
  })
  assert seq::to_list(numbers) == [Ok(1), Ok(2), Err("three")]
  // The channel is empty now, and the elements are still there.
  assert seq::to_list(numbers) == [Ok(1), Ok(2), Err("three")]
}
```

## Stages

### `map`

```cheby
pub fn map<T, U>(s: Seq<T>, f: fn(T) -> U) -> Seq<U>
```

Returns the results of calling `f` on each element (D-3281).

```cheby
test "map calls f on each element" {
  assert seq::range(1, 4) |> seq::map(_, fn(n) { n * 10 }) |> seq::to_list == [10, 20, 30]
}
```

### `filter`

```cheby
pub fn filter<T>(s: Seq<T>, keep: fn(T) -> Bool) -> Seq<T>
```

Returns the elements for which `keep` returns `True` (D-3281).

```cheby
test "filter keeps elements" {
  assert seq::range(1, 6) |> seq::filter(_, fn(n) { n % 2 == 0 }) |> seq::to_list == [2, 4]
}
```

### `filter_map`

```cheby
pub fn filter_map<T, U>(s: Seq<T>, f: fn(T) -> Option<U>) -> Seq<U>
```

Calls `f` on each element and returns the values of the `Some` results (D-3281).

```cheby
test "filter_map keeps the values" {
  let parsed = seq::from_list(["1", "x", "3"])
    |> seq::filter_map(_, fn(text) { result::to_option(int::parse(text)) })
  assert seq::to_list(parsed) == [1, 3]
}
```

### `flat_map`

```cheby
pub fn flat_map<T, U>(s: Seq<T>, f: fn(T) -> Seq<U>) -> Seq<U>
```

Calls `f` on each element and returns the elements of each resulting sequence, in order (D-3281). `f` returns a `Seq`, so a callback that has a list wraps it in [`from_list`](#from_list).

```cheby
test "flat_map joins sequences" {
  let pairs = seq::range(0, 3) |> seq::flat_map(_, fn(n) { seq::repeat(n, n) })
  assert seq::to_list(pairs) == [1, 2, 2]
}
```

### `take`

```cheby
pub fn take<T>(s: Seq<T>, amount: Int) -> Seq<T>
```

Returns the first `amount` elements (D-3281). It asks `s` for no more than those, so it does not wait for an element after the last one it gives (D-3279).

- **Clamps:** a negative `amount` counts as 0 (D-298).

```cheby
test "take asks for no more than it gives" {
  let firsts = seq::iterate(1, fn(n) {
    assert n < 3
    n + 1
  })
  assert firsts |> seq::take(_, 3) |> seq::to_list == [1, 2, 3]
}
```

### `drop`

```cheby
pub fn drop<T>(s: Seq<T>, amount: Int) -> Seq<T>
```

Returns the elements after the first `amount` (D-3281). Those are computed all the same.

- **Clamps:** a negative `amount` counts as 0 (D-298).

```cheby
test "drop leaves the rest" {
  assert seq::range(0, 5) |> seq::drop(_, 3) |> seq::to_list == [3, 4]
  assert seq::range(0, 2) |> seq::drop(_, 3) |> seq::to_list == []
}
```

### `take_while`

```cheby
pub fn take_while<T>(s: Seq<T>, keep: fn(T) -> Bool) -> Seq<T>
```

Returns the elements before the first one for which `keep` returns `False` (D-3281). That element is computed, and nothing after it.

```cheby
test "take_while ends an infinite sequence" {
  let squares = seq::iterate(1, fn(n) { n + 1 }) |> seq::map(_, fn(n) { n * n })
  assert squares |> seq::take_while(_, fn(n) { n < 20 }) |> seq::to_list == [1, 4, 9, 16]
}
```

### `drop_while`

```cheby
pub fn drop_while<T>(s: Seq<T>, skip: fn(T) -> Bool) -> Seq<T>
```

Returns the elements from the first one for which `skip` returns `False` on (D-3281). `skip` is not called after that.

```cheby
test "drop_while tests only the front" {
  let rest = seq::from_list([1, 2, 5, 1]) |> seq::drop_while(_, fn(n) { n < 3 })
  assert seq::to_list(rest) == [5, 1]
}
```

### `enumerate`

```cheby
pub fn enumerate<T>(s: Seq<T>) -> Seq<(Int, T)>
```

Returns each element with its position, counting from 0 (D-3281).

```cheby
test "enumerate counts from 0" {
  assert seq::to_list(seq::enumerate(seq::from_list(["a", "b"]))) == [(0, "a"), (1, "b")]
}
```

### `zip`

```cheby
pub fn zip<T, U>(s: Seq<T>, other: Seq<U>) -> Seq<(T, U)>
```

Returns the pairs of the elements of `s` and `other` at the same position, as many as the shorter one has (D-3281). For each pair it asks `s` first, and it does not ask `other` when `s` has ended. When `other` ends first, one element of `s` more than there are pairs is computed.

```cheby
test "zip ends with the shorter sequence" {
  let numbered = seq::zip(seq::from_list(["a", "b"]), seq::iterate(1, fn(n) { n + 1 }))
  assert seq::to_list(numbered) == [("a", 1), ("b", 2)]
}
```

### `append`

```cheby
pub fn append<T>(s: Seq<T>, other: Seq<T>) -> Seq<T>
```

Returns the elements of `s`, then those of `other` (D-3281).

```cheby
test "append joins two sequences" {
  assert seq::to_list(seq::append(seq::range(0, 2), seq::from_list([9]))) == [0, 1, 9]
}
```

### `scan`

```cheby
pub fn scan<T, A>(s: Seq<T>, initial: A, f: fn(A, T) -> A) -> Seq<A>
```

Returns the value of the fold after each element, without `initial`, as [`list::scan`](list.md#scan) does (D-3281).

```cheby
test "scan leaves out the initial value" {
  assert seq::range(1, 5) |> seq::scan(_, 0, int::add) |> seq::to_list == [1, 3, 6, 10]
}
```

### `chunks`

```cheby
pub fn chunks<T>(s: Seq<T>, n: Int) -> Seq<List<T>>
  requires n >= 1
```

Returns runs of `n` elements from the front. The last run holds what is left, so it may be shorter (D-3281).

- **Requires:** `n >= 1` (D-2341).
- **Panics:** when `n` is below 1.

```cheby
test "chunks cuts from the front" {
  assert seq::to_list(seq::chunks(seq::range(0, 5), 2)) == [[0, 1], [2, 3], [4]]
}
```

### `remember`

```cheby
pub fn remember<T>(s: Seq<T>) -> Seq<T>
```

Returns the elements of `s`, each computed at most once (D-3280). An element is kept for as long as something holds the sequence from that element on. A fold over a remembered sequence that nothing else holds keeps nothing.

- When two fibers need the same element, one computes it and the other waits.
- A panic while an element is computed is kept. Everyone who reads that element panics with the same message and location, and the callbacks do not run again.
- When the fiber that computes an element is cancelled, the element stays open, and the next fiber that reads it computes it.
- An element whose computation reads the same element waits for itself, which is a deadlock ([§10.4](../spec/10-concurrency.md#104-detached-fibers)).

A sequence that remembers already is returned as it is. To read a channel, remember an `unfold` whose callback calls `channel::receive`:

```cheby
fn values<T>(receiver: channel::Receiver<T>) -> seq::Seq<T> {
  let received = seq::unfold(Nil, fn(_) {
    case channel::receive(receiver) {
      Ok(value) => Some((value, Nil))
      Err(Nil) => None
    }
  })
  seq::remember(received)
}
```

```cheby
test "remember computes each element once" {
  let (calls, called) = channel::new::<Int>(10)
  let squares = seq::range(0, 3)
    |> seq::map(_, fn(n) {
      let assert Ok(Nil) = channel::send(calls, n)
      n * n
    })
    |> seq::remember
  assert seq::to_list(squares) == [0, 1, 4]
  assert seq::to_list(squares) == [0, 1, 4]
  // Each element was computed once.
  assert channel::to_list(called) == [0, 1, 2]
}
```

## Ends

### `next`

```cheby
pub fn next<T>(s: Seq<T>) -> Option<(T, Seq<T>)>
```

Returns the first element and the rest of the sequence, or `None` when there is no element (D-3281). The rest goes on after that element and does not compute it again. Each call allocates for every stage, so a pipeline that reads every element is faster with [`fold`](#fold).

```cheby
test "next gives the rest" {
  let assert Some((first, rest)) = seq::next(seq::range(7, 9))
  assert first == 7
  assert seq::to_list(rest) == [8]
  let ended = case seq::next(seq::range(0, 0)) {
    Some(_) => False
    None => True
  }
  assert ended
}
```

### `fold`

```cheby
pub fn fold<T, A>(s: Seq<T>, initial: A, f: fn(A, T) -> A) -> A
```

Combines the elements from front to back, starting with `initial`, as [`list::fold`](list.md#fold) does (D-3281).

```cheby
test "fold sums a range" {
  assert seq::fold(seq::range(1, 101), 0, int::add) == 5_050
}
```

### `try_fold`

```cheby
pub fn try_fold<T, A, E>(s: Seq<T>, initial: A, f: fn(A, T) -> Result<A, E>) -> Result<A, E>
```

Combines the elements as `fold` does and stops at the first `Err` that `f` returns (D-1080, D-3281).

```cheby
test "try_fold stops at an error" {
  fn total(texts: List<String>) -> Result<Int, Nil> {
    use sum, text <- seq::try_fold(seq::from_list(texts), 0)
    use n <- result::try(int::parse(text))
    Ok(sum + n)
  }
  assert total(["1", "2"]) == Ok(3)
  assert total(["1", "x", "2"]) == Err(Nil)
}
```

### `each`

```cheby
pub fn each<T>(s: Seq<T>, f: fn(T))
```

Calls `f` on each element, in order (D-3281).

```cheby
test "each runs in order" {
  let (tx, rx) = channel::new::<Int>(3)
  seq::each(seq::range(0, 3), fn(n) {
    let assert Ok(Nil) = channel::send(tx, n)
    Nil
  })
  let _ = tx
  assert channel::to_list(rx) == [0, 1, 2]
}
```

### `try_each`

```cheby
pub fn try_each<T, E>(s: Seq<T>, f: fn(T) -> Result<Nil, E>) -> Result<Nil, E>
```

Calls `f` on each element, in order, and stops at the first `Err` it returns (D-3281).

```cheby
test "try_each stops at an error" {
  let outcome = seq::try_each(seq::iterate(1, fn(n) { n + 1 }), fn(n) {
    case n < 4 {
      True => Ok(Nil)
      False => Err(n)
    }
  })
  assert outcome == Err(4)
}
```

### `find`

```cheby
pub fn find<T>(s: Seq<T>, predicate: fn(T) -> Bool) -> Option<T>
```

Returns the first element for which `predicate` returns `True` (D-3281). It computes nothing after it.

```cheby
test "find stops at the first match" {
  assert seq::find(seq::iterate(1, fn(n) { n * 3 }), fn(n) { n > 50 }) == Some(81)
  assert seq::find(seq::range(0, 3), fn(n) { n > 5 }) == None
}
```

### `find_map`

```cheby
pub fn find_map<T, U>(s: Seq<T>, f: fn(T) -> Option<U>) -> Option<U>
```

Returns the value of the first `Some` that `f` returns (D-3281).

```cheby
test "find_map gives the first value" {
  let found = seq::from_list(["a", "7", "8"])
    |> seq::find_map(_, fn(text) { result::to_option(int::parse(text)) })
  assert found == Some(7)
}
```

### `any`

```cheby
pub fn any<T>(s: Seq<T>, predicate: fn(T) -> Bool) -> Bool
```

Returns whether `predicate` returns `True` for an element, and stops at the first one (D-3281). It is `False` for an empty sequence.

```cheby
test "any stops at the first match" {
  assert seq::any(seq::iterate(1, fn(n) { n + 1 }), fn(n) { n > 9 })
  assert !seq::any(seq::range(0, 0), fn(_) { True })
}
```

### `all`

```cheby
pub fn all<T>(s: Seq<T>, predicate: fn(T) -> Bool) -> Bool
```

Returns whether `predicate` returns `True` for every element, and stops at the first one for which it does not (D-3281). It is `True` for an empty sequence.

```cheby
test "all stops at the first failure" {
  assert !seq::all(seq::iterate(1, fn(n) { n + 1 }), fn(n) { n < 9 })
  assert seq::all(seq::range(0, 0), fn(_) { False })
}
```

### `to_list`

```cheby
pub fn to_list<T>(s: Seq<T>) -> List<T>
```

Returns the elements as a list (D-3281).

```cheby
test "to_list gives every element" {
  assert seq::to_list(seq::range(0, 3)) == [0, 1, 2]
}
```
