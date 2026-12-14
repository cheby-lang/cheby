# `std::gen::collections`

Generators of the collections of std's other modules, for property tests (D-2016): [`heap_of`](#heap_of), [`multimap_of`](#multimap_of), [`ordered_map_of`](#ordered_map_of), [`ordered_multimap_of`](#ordered_multimap_of), [`ordered_set_of`](#ordered_set_of), [`sorted_map_of`](#sorted_map_of), [`sorted_multimap_of`](#sorted_multimap_of) and [`sorted_set_of`](#sorted_set_of). Each draws a list, as [`gen::list`](../gen.md#list) does, and builds the collection with its module's `from_list`, so shrinking removes elements. The combinators and the generators of the built-in types, `Map` and `Set` among them, are in [`std::gen`](../gen.md).

- **Importing it.** A test writes `import std::gen::collections`, which binds the name `collections` (D-351), beside `import std::gen`, and calls `collections::sorted_map_of(gen::int(), gen::string())`. `std::gen` alone does not bring it into scope. The name `collections` is then taken for the whole module, so a `let`, a parameter or a pattern binding named `collections` is an error, and `import std::gen::collections as …` gives the module another name (§5.2.3, D-062).
- **Written in Cheby.** The module has no kernels. It imports `std::gen`, `std::list`, `std::ops` and the modules of the eight collections, and nothing else, so a program that imports it loads those modules and the modules they import, and no other area module's (D-1177, D-2016, D-2018). The models of the collections that D-2017 puts in its tests add an import of `std::property`, and so bring `std::property` and the modules it imports into those programs too (D-2017).
- **Constants.** Its functions run in constants, as those of `std::gen` do, so a constant may hold what `gen::sample` returns (D-1977).
- **Status.** Wave 1 of property testing ships it on native with `std::gen`, and it runs on JS unchanged with M4's JS runtime (D-1847, D-2016).

## `std::heap`

### `heap_of`

```cheby
pub fn heap_of<T: Compare>(item: gen::Generator<T>) -> gen::Generator<heap::Heap<T>>
```

Gives a `Heap<T>` of items drawn from `item`. It draws a list, as [`gen::list`](../gen.md#list) does, and builds the heap with `heap::from_list`, so every heap it gives pops its smallest item first. A generator of heaps that pop their largest item first is `gen::map(gen::list(item), heap::from_list_max)` (D-2012). Shrinking removes items.

```cheby
test "heap_of builds heaps from drawn items" {
  let drawn = gen::sample(collections::heap_of(gen::int()), 0, 50)
  assert list::all(drawn, fn(h) { heap::size(h) <= 100 })
}
```

## `std::multimap`

### `multimap_of`

```cheby
pub fn multimap_of<K, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<multimap::Multimap<K, V>>
```

Gives a `Multimap<K, V>`. It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with `multimap::from_list`. Shrinking removes pairs.

```cheby
test "multimap_of builds multimaps from drawn pairs" {
  let drawn = gen::sample(collections::multimap_of(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(multimap::keys(m), fn(k) { k == 1 }) })
}
```

## `std::ordered_map`

### `ordered_map_of`

```cheby
pub fn ordered_map_of<K, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<ordered_map::OrderedMap<K, V>>
```

Gives an `OrderedMap<K, V>`. It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with `ordered_map::from_list`. Shrinking removes pairs.

```cheby
test "ordered_map_of builds ordered maps from drawn pairs" {
  let drawn = gen::sample(collections::ordered_map_of(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(ordered_map::keys(m), fn(k) { k == 1 }) })
}
```

## `std::ordered_multimap`

### `ordered_multimap_of`

```cheby
pub fn ordered_multimap_of<K, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<ordered_multimap::OrderedMultimap<K, V>>
```

Gives an `OrderedMultimap<K, V>`. It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with `ordered_multimap::from_list`. Shrinking removes pairs.

```cheby
test "ordered_multimap_of builds ordered multimaps from drawn pairs" {
  let drawn = gen::sample(collections::ordered_multimap_of(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(ordered_multimap::keys(m), fn(k) { k == 1 }) })
}
```

## `std::ordered_set`

### `ordered_set_of`

```cheby
pub fn ordered_set_of<T>(item: gen::Generator<T>) -> gen::Generator<ordered_set::OrderedSet<T>>
```

Gives an `OrderedSet<T>`. It draws a list from `item`, as [`gen::list`](../gen.md#list) does, and builds the result with `ordered_set::from_list`. Shrinking removes items.

```cheby
test "ordered_set_of builds ordered sets from drawn items" {
  let drawn = gen::sample(collections::ordered_set_of(gen::int_between(1, 3)), 0, 50)
  assert list::all(drawn, fn(s) { ordered_set::size(s) <= 3 })
}
```

## `std::sorted_map`

### `sorted_map_of`

```cheby
pub fn sorted_map_of<K: Compare, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<sorted_map::SortedMap<K, V>>
```

Gives a `SortedMap<K, V>`. It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with `sorted_map::from_list`. Shrinking removes pairs.

```cheby
test "sorted_map_of builds sorted maps from drawn pairs" {
  let drawn = gen::sample(collections::sorted_map_of(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(sorted_map::keys(m), fn(k) { k == 1 }) })
}
```

## `std::sorted_multimap`

### `sorted_multimap_of`

```cheby
pub fn sorted_multimap_of<K: Compare, V>(
  key: gen::Generator<K>,
  value: gen::Generator<V>,
) -> gen::Generator<sorted_multimap::SortedMultimap<K, V>>
```

Gives a `SortedMultimap<K, V>`. It draws a list of pairs, as `gen::list` of `gen::pair` does, with keys from `key` and values from `value`, and builds the result with `sorted_multimap::from_list`. Shrinking removes pairs.

```cheby
test "sorted_multimap_of builds sorted multimaps from drawn pairs" {
  let drawn = gen::sample(collections::sorted_multimap_of(gen::constant(1), gen::bool()), 0, 50)
  assert list::all(drawn, fn(m) { list::all(sorted_multimap::keys(m), fn(k) { k == 1 }) })
}
```

## `std::sorted_set`

### `sorted_set_of`

```cheby
pub fn sorted_set_of<T: Compare>(item: gen::Generator<T>) -> gen::Generator<sorted_set::SortedSet<T>>
```

Gives a `SortedSet<T>`. It draws a list from `item`, as [`gen::list`](../gen.md#list) does, and builds the result with `sorted_set::from_list`. Shrinking removes items.

```cheby
test "sorted_set_of builds sorted sets from drawn items" {
  let drawn = gen::sample(collections::sorted_set_of(gen::int_between(1, 3)), 0, 50)
  assert list::all(drawn, fn(s) { sorted_set::size(s) <= 3 })
}
```
