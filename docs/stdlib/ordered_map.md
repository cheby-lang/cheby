# `std::ordered_map`

A persistent map that keeps its entries in the order their keys were first inserted (D-331, D-337). Unlike `Map`, whose iteration order changes between runs (D-093), an ordered map iterates in the order of its input, so a program that reads entries and writes them back keeps their order.

```cheby
pub type OrderedMap<K, V>
```

`OrderedMap` is opaque. Values are immutable, so every update returns a new map, and the old one stays usable.

- **Order.** `keys`, `values`, `to_list`, `fold`, `try_fold`, `each`, `any`, `all`, `find`, `count`, `show` and debug printing go from the key inserted first to the key inserted last. Inserting a key that is already present keeps its position and replaces its value. Removing a key and inserting it again moves it to the end (D-340).
- **Keys.** Keys need no interface. They are compared with `==` and hashed with the built-in hash, as in `Map` (§3.13), so a key that contains a function or a handle panics when it is inserted or looked up (D-233).
- **Written in Cheby.** The module is written in Cheby over `std::map`, with no kernel of its own (D-336). The representation is not specified. One that meets the costs below is a `Map` from each key to its value and the keys just before and after it, a doubly linked list threaded through the map, plus the oldest and the newest key. Keys are hashed and compared by the runtime's built-in routines, and no `compare` of the key type is ever called.
- **Equality, hashing and printing.** The module supplies its own `==`, hashing and debug printing through the standard-library-only attribute of D-342 (§3.13), so they follow the entries in order rather than the representation. Two ordered maps are `==` only when they hold the same entries in the same order, and their hash covers the order (D-343). Debug printing writes `ordered_map::from_list([…])` with the entries in order, each one debug-printed (D-344).
- **Interfaces.** `OrderedMap<K, V>` satisfies `Show` when `K` and `V` do (D-344). It does not satisfy `Compare`.
- **Costs.** For a map of n entries, a lookup takes O(log n), effectively constant as in `Map`, and an update, including `remove`, takes O(log n): a few lookups and updates of the hashed index, with no comparison of keys. Iterating takes O(n) in the same sense as `Map`'s costs: `to_list`, `values`, `fold`, `each` and `map_values` walk the insertion order from the oldest key and look each key up in the hashed index, which gives its value and the next key, so they make n lookups, each O(log n) and effectively constant (D-848). `try_fold`, `any`, `all` and `find` walk the same way until they stop, so a walk that stops after k entries takes O(k) in the same sense (D-1082).

```cheby
test "ordered maps compare, hash and print by contents and order" {
  let ab = ordered_map::from_list([("a", 1), ("b", 2)])
  let ba = ordered_map::from_list([("b", 2), ("a", 1)])
  let grown = ordered_map::insert(ordered_map::from_list([("a", 1)]), "b", 2)
  assert ab == grown
  assert ab != ba
  assert set::size(set::from_list([ab, grown, ba])) == 2
  assert "{ba:?}" == "ordered_map::from_list([(\"b\", 2), (\"a\", 1)])"
}
```

## Building

### `new`

```cheby
pub fn new<K, V>() -> OrderedMap<K, V>
```

Returns an empty map.

- **Cost:** O(1), required (D-300).

```cheby
test "new is empty" {
  let empty = ordered_map::new::<String, Int>()
  assert ordered_map::is_empty(empty)
  assert ordered_map::to_list(empty) == []
}
```

### `from_list`

```cheby
pub fn from_list<K, V>(pairs: List<(K, V)>) -> OrderedMap<K, V>
```

Returns a map with the given pairs, as if each pair were inserted in turn. When the list repeats a key, the last value wins (D-329) and the key keeps the position of its first occurrence (D-340).

- **Cost:** O(n log n), where n is the length of `pairs`. Required (D-300).

```cheby
test "from_list keeps the first position and the last value" {
  let fruit = ordered_map::from_list([("pear", 1), ("apple", 2), ("pear", 3)])
  assert ordered_map::to_list(fruit) == [("pear", 3), ("apple", 2)]
}
```

## Size

### `size`

```cheby
pub fn size<K, V>(m: OrderedMap<K, V>) -> Int
```

Returns the number of keys.

- **Cost:** O(1), required (D-300).

```cheby
test "size counts keys" {
  assert ordered_map::size(ordered_map::from_list([("a", 1), ("b", 2), ("a", 3)])) == 2
  assert ordered_map::size(ordered_map::new::<String, Int>()) == 0
}
```

### `is_empty`

```cheby
pub fn is_empty<K, V>(m: OrderedMap<K, V>) -> Bool
```

Tells whether the map has no keys.

- **Cost:** O(1), required (D-300).

```cheby
test "is_empty tells an empty map" {
  assert ordered_map::is_empty(ordered_map::new::<String, Int>())
  assert !ordered_map::is_empty(ordered_map::from_list([("a", 1)]))
}
```

## Lookup

### `get`

```cheby
pub fn get<K, V>(m: OrderedMap<K, V>, key: K) -> Option<V>
```

Returns the value stored under `key`.

- **Fails:** `None` when `key` is not in the map.
- **Cost:** O(log n), effectively constant. Required (D-300).

```cheby
test "get looks a key up" {
  let ages = ordered_map::from_list([("ada", 36), ("alan", 41)])
  assert ordered_map::get(ages, "alan") == Some(41)
  assert ordered_map::get(ages, "grace") == None
}
```

### `get_or`

```cheby
pub fn get_or<K, V>(m: OrderedMap<K, V>, key: K, default: V) -> V
```

Returns the value stored under `key`, or `default` when `key` is not in the map, as `map::get_or` does for a `Map` (D-1648, D-1659).

- **Cost:** O(log n), effectively constant. Informative.

```cheby
test "get_or falls back for a missing key" {
  let ages = ordered_map::from_list([("ada", 36), ("alan", 41)])
  assert ordered_map::get_or(ages, "ada", 0) == 36
  assert ordered_map::get_or(ages, "grace", 0) == 0
}
```

### `has_key`

```cheby
pub fn has_key<K, V>(m: OrderedMap<K, V>, key: K) -> Bool
```

Tells whether `key` is in the map.

- **Cost:** O(log n), effectively constant. Required (D-300).

```cheby
test "has_key tells whether a key is present" {
  let ages = ordered_map::from_list([("ada", 36)])
  assert ordered_map::has_key(ages, "ada")
  assert !ordered_map::has_key(ages, "alan")
}
```

### `first`

```cheby
pub fn first<K, V>(m: OrderedMap<K, V>) -> Option<(K, V)>
```

Returns the entry that comes first in the map's order, the oldest key still present.

- **Fails:** `None` when the map is empty.
- **Cost:** O(log n), required (D-300).

```cheby
test "first is the oldest key" {
  let queue = ordered_map::from_list([("bob", 2), ("ada", 1), ("cy", 3)])
  assert ordered_map::first(queue) == Some(("bob", 2))
  assert ordered_map::first(ordered_map::remove(queue, "bob")) == Some(("ada", 1))
  assert ordered_map::first(ordered_map::new::<String, Int>()) == None
}
```

### `last`

```cheby
pub fn last<K, V>(m: OrderedMap<K, V>) -> Option<(K, V)>
```

Returns the entry that comes last in the map's order, the key inserted most recently.

- **Fails:** `None` when the map is empty.
- **Cost:** O(log n), required (D-300).

```cheby
test "last is the newest key" {
  let queue = ordered_map::from_list([("bob", 2), ("ada", 1), ("cy", 3)])
  assert ordered_map::last(queue) == Some(("cy", 3))
  assert ordered_map::last(ordered_map::new::<String, Int>()) == None
}
```

## Updating

### `insert`

```cheby
pub fn insert<K, V>(m: OrderedMap<K, V>, key: K, value: V) -> OrderedMap<K, V>
```

Returns the map with `value` stored under `key`. A new key goes at the end. A key already present keeps its position, and only its value is replaced (D-340).

- **Cost:** O(log n), required (D-300).

```cheby
test "insert adds at the end and replaces in place" {
  let start = ordered_map::from_list([("b", 1), ("a", 2)])
  let added = ordered_map::insert(start, "c", 3)
  let replaced = ordered_map::insert(added, "b", 10)
  assert ordered_map::to_list(added) == [("b", 1), ("a", 2), ("c", 3)]
  assert ordered_map::to_list(replaced) == [("b", 10), ("a", 2), ("c", 3)]
  assert ordered_map::to_list(start) == [("b", 1), ("a", 2)]
}
```

### `remove`

```cheby
pub fn remove<K, V>(m: OrderedMap<K, V>, key: K) -> OrderedMap<K, V>
```

Returns the map without `key`. The other keys keep their order. The map is returned unchanged when `key` is not in it. A removed key that is inserted again goes at the end (D-340).

- **Cost:** O(log n), required (D-300).

```cheby
test "remove then insert moves a key to the end" {
  let start = ordered_map::from_list([("a", 1), ("b", 2), ("c", 3)])
  let removed = ordered_map::remove(start, "a")
  let back = ordered_map::insert(removed, "a", 1)
  assert ordered_map::keys(removed) == ["b", "c"]
  assert ordered_map::keys(back) == ["b", "c", "a"]
  assert back != start
  assert ordered_map::remove(start, "z") == start
}
```

### `pop`

```cheby
pub fn pop<K, V>(m: OrderedMap<K, V>, key: K) -> (Option<V>, OrderedMap<K, V>)
```

Returns `Some` of the value stored under `key` and the map without `key`, or `None` and the map unchanged when `key` is not in it, with one lookup (D-2146). The other keys keep their order, as for `remove`.

- **Cost:** O(log n), required (D-300).

```cheby
test "pop returns the value and keeps the order of the rest" {
  let start = ordered_map::from_list([("a", 1), ("b", 2), ("c", 3)])
  let assert (Some(2), rest) = ordered_map::pop(start, "b")
  assert ordered_map::keys(rest) == ["a", "c"]
  assert ordered_map::pop(start, "z") == (None, start)
}
```

### `upsert`

```cheby
pub fn upsert<K, V>(m: OrderedMap<K, V>, key: K, update: fn(Option<V>) -> V) -> OrderedMap<K, V>
```

Calls `update` once, with `Some` of the value stored under `key` or `None` when there is none, and stores its result under `key`. A key already present keeps its position, and a new key goes at the end (D-340).

- **Cost:** O(log n), plus the call to `update`. Required (D-300).

```cheby
test "upsert keeps the position of an existing key" {
  fn bump(previous: Option<Int>) -> Int {
    case previous {
      Some(n) => n + 1
      None => 1
    }
  }
  let words = ["to", "be", "or", "not", "to", "be"]
  let counts = list::fold(words, ordered_map::new(), fn(acc, word) {
    ordered_map::upsert(acc, word, bump)
  })
  assert ordered_map::to_list(counts) == [("to", 2), ("be", 2), ("or", 1), ("not", 1)]
}
```

### `merge`

```cheby
pub fn merge<K, V>(m: OrderedMap<K, V>, other: OrderedMap<K, V>) -> OrderedMap<K, V>
```

Returns the entries of both maps, as if each entry of `other` were inserted into `m` in `other`'s order. On a shared key the value from `other` wins and the key keeps its position in `m`. Keys only in `other` follow, in `other`'s order (D-340).

- **Cost:** O(k log (n + k)), where k is the size of `other`. Required (D-300).

```cheby
test "merge appends new keys and replaces shared ones in place" {
  let base = ordered_map::from_list([("b", 1), ("a", 2)])
  let changes = ordered_map::from_list([("c", 30), ("b", 10)])
  assert ordered_map::to_list(ordered_map::merge(base, changes)) == [("b", 10), ("a", 2), ("c", 30)]
}
```

## Iterating

### `keys`

```cheby
pub fn keys<K, V>(m: OrderedMap<K, V>) -> List<K>
```

Returns the keys in the map's order.

- **Cost:** O(n), required (D-300).

```cheby
test "keys come in insertion order" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::keys(scores) == ["b", "c", "a"]
}
```

### `values`

```cheby
pub fn values<K, V>(m: OrderedMap<K, V>) -> List<V>
```

Returns the values in the order of their keys.

- **Cost:** O(n), required (D-300).

```cheby
test "values follow the order of their keys" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::values(scores) == [2, 3, 1]
}
```

### `to_list`

```cheby
pub fn to_list<K, V>(m: OrderedMap<K, V>) -> List<(K, V)>
```

Returns the entries as pairs, in the map's order. `ordered_map::from_list(ordered_map::to_list(m))` is `m`.

- **Cost:** O(n), required (D-300).

```cheby
test "to_list gives the entries in insertion order" {
  let scores = ordered_map::from_list([("b", 2), ("a", 1)])
  assert ordered_map::to_list(scores) == [("b", 2), ("a", 1)]
}
```

### `fold`

```cheby
pub fn fold<K, V, A>(m: OrderedMap<K, V>, initial: A, f: fn(A, K, V) -> A) -> A
```

Combines the entries in the map's order, starting from `initial` and calling `f` once per entry.

- **Cost:** O(n), plus the calls to `f`. Required (D-300).

```cheby
test "fold visits the keys in insertion order" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::fold(scores, "", fn(text, key, _) { text + key }) == "bca"
}
```

### `each`

```cheby
pub fn each<K, V>(m: OrderedMap<K, V>, f: fn(K, V))
```

Calls `f` once per entry, in the map's order, for its effects.

- **Cost:** O(n), plus the calls to `f`. Required (D-300).

```cheby
test "each calls the function once per entry" {
  let lengths = ordered_map::from_list([("bb", 2), ("a", 1)])
  ordered_map::each(lengths, fn(key, value) { assert string::length(key) == value })
}
```

### `try_fold`

```cheby
pub fn try_fold<K, V, A, E>(m: OrderedMap<K, V>, initial: A, f: fn(A, K, V) -> Result<A, E>) -> Result<A, E>
```

Combines the entries like `fold`, in the map's order, with a callback that can fail. It calls `f` once per entry, stops calling it at the first `Err` and returns that `Err`, and otherwise returns `Ok` of the last result, which is `Ok(initial)` for an empty map (D-1080).

- **Fails:** the first `Err` that `f` returns.
- **Cost:** O(n), plus the calls to `f`, and O(k) when it stops after k entries. Informative.

```cheby
test "try_fold stops at the first error" {
  fn add_small(total: Int, key: String, value: Int) -> Result<Int, String> {
    case value < 10 {
      True => Ok(total + value)
      False => Err(key)
    }
  }
  let scores = ordered_map::from_list([("b", 2), ("c", 30), ("a", 40)])
  assert ordered_map::try_fold(scores, 0, add_small) == Err("c")
  let small = ordered_map::remove(ordered_map::remove(scores, "c"), "a")
  assert ordered_map::try_fold(small, 0, add_small) == Ok(2)
  assert ordered_map::try_fold(ordered_map::new(), 7, add_small) == Ok(7)
  let stops = ordered_map::try_fold(scores, 0, fn(total, key, value) {
    case key {
      "a" => panic as "not reached"
      "c" => Err(total)
      _ => Ok(total + value)
    }
  })
  assert stops == Err(2)
}
```

`try_fold`, `any`, `all` and `find` walk the insertion order and look each key up, as `fold` does (D-848), and stop where the callback does, so the entries after the stop are never visited (D-1082).

### `any`

```cheby
pub fn any<K, V>(m: OrderedMap<K, V>, predicate: fn(K, V) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for some entry. It calls `predicate` in the map's order, stops at the first such entry, and is `False` for an empty map.

- **Cost:** O(n), plus the calls to `predicate`, and O(k) when it stops after k entries. Informative.

```cheby
test "any stops at the first match" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::any(scores, fn(key, value) {
    case key {
      "a" => panic as "not reached"
      _ => value == 3
    }
  })
  assert !ordered_map::any(scores, fn(_, value) { value > 3 })
  assert !ordered_map::any(ordered_map::new::<String, Int>(), fn(_, _) { True })
}
```

### `all`

```cheby
pub fn all<K, V>(m: OrderedMap<K, V>, predicate: fn(K, V) -> Bool) -> Bool
```

Tells whether `predicate` returns `True` for every entry. It calls `predicate` in the map's order, stops at the first entry for which it returns `False`, and is `True` for an empty map.

- **Cost:** O(n), plus the calls to `predicate`, and O(k) when it stops after k entries. Informative.

```cheby
test "all needs every entry to match" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::all(scores, fn(_, value) { value > 0 })
  assert !ordered_map::all(scores, fn(key, value) {
    case key {
      "a" => panic as "not reached"
      _ => value < 3
    }
  })
  assert ordered_map::all(ordered_map::new::<String, Int>(), fn(_, _) { False })
}
```

### `find`

```cheby
pub fn find<K, V>(m: OrderedMap<K, V>, predicate: fn(K, V) -> Bool) -> Option<(K, V)>
```

Returns the first entry in the map's order for which `predicate` returns `True`. It stops calling `predicate` at that entry.

- **Fails:** `None` when no entry matches.
- **Cost:** O(n), plus the calls to `predicate`, and O(k) when it stops after k entries. Informative.

```cheby
test "find returns the first match in insertion order" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::find(scores, fn(_, value) { value != 2 }) == Some(("c", 3))
  assert ordered_map::find(scores, fn(_, value) { value > 3 }) == None
}
```

### `count`

```cheby
pub fn count<K, V>(m: OrderedMap<K, V>, predicate: fn(K, V) -> Bool) -> Int
```

Returns the number of entries for which `predicate` returns `True`, as `list::count` does for a list (D-1659). It calls `predicate` once per entry, in the map's order.

- **Cost:** O(n), plus the calls to `predicate`. Informative.

```cheby
test "count counts the matching entries" {
  let scores = ordered_map::from_list([("b", 2), ("c", 3), ("a", 1)])
  assert ordered_map::count(scores, fn(_, value) { value > 1 }) == 2
  assert ordered_map::count(ordered_map::new::<String, Int>(), fn(_, _) { True }) == 0
}
```

## Transforming

### `map_values`

```cheby
pub fn map_values<K, V, W>(m: OrderedMap<K, V>, f: fn(K, V) -> W) -> OrderedMap<K, W>
```

Returns a map with the same keys in the same order, each value replaced by `f` of its key and value. `f` is called once per entry, in the map's order.

- **Cost:** O(n), plus the calls to `f`. Required (D-300).

```cheby
test "map_values keeps the keys and their order" {
  let counts = ordered_map::from_list([("b", 2), ("a", 1)])
  let labels = ordered_map::map_values(counts, fn(key, value) { "{key}={value}" })
  assert ordered_map::to_list(labels) == [("b", "b=2"), ("a", "a=1")]
}
```

### `filter`

```cheby
pub fn filter<K, V>(m: OrderedMap<K, V>, keep: fn(K, V) -> Bool) -> OrderedMap<K, V>
```

Returns the entries for which `keep` returns `True`, in the same order. `keep` is called once per entry, in the map's order.

- **Cost:** O(n log n), plus the calls to `keep`. Required (D-300).

```cheby
test "filter keeps the matching entries in order" {
  let counts = ordered_map::from_list([("c", 3), ("b", 2), ("a", 1)])
  let odd = ordered_map::filter(counts, fn(_, value) { value % 2 == 1 })
  assert ordered_map::keys(odd) == ["c", "a"]
}
```

## Text

### `show`

```cheby
pub fn show<K: Show, V: Show>(m: OrderedMap<K, V>) -> String
```

Makes `OrderedMap<K, V>` satisfy `Show` when `K` and `V` do (§8.8, D-064, D-344). The text follows D-355: `ordered_map::from_list([`, the entries in the map's order as pairs written with `show`, and `])`.

- **Cost:** O(n), plus the `show` of every key and value. Informative.

```cheby
test "an ordered map shows its entries in order" {
  let scores = ordered_map::from_list([("b", 2), ("a", 1)])
  assert ordered_map::show(scores) == "ordered_map::from_list([(b, 2), (a, 1)])"
  assert "{scores}" == "ordered_map::from_list([(b, 2), (a, 1)])"
}
```

## Generating values

### `generator`

```cheby
pub fn generator<K, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<OrderedMap<K, V>>
```

A generator of `OrderedMap<K, V>` values for property tests ([`std::gen`](gen.md), D-1821). It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with [`from_list`](#from_list). Shrinking removes pairs. The parameters are `key` and `value`, because a parameter cannot have the name of the module's function `keys` (§5.2.3).

```cheby
test "generator builds ordered maps from drawn pairs" {
  let drawn = gen::sample(ordered_map::generator(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(ordered_map::keys(m), fn(k) { k == 1 }) })
}
```
