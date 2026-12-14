# `std::gen::clock`

Generators of spans and points in time, for property tests (D-2016): [`duration`](#duration), [`instant`](#instant) and [`timestamp`](#timestamp). The combinators and the generators of the built-in types are in [`std::gen`](../gen.md).

- **Importing it.** A test writes `import std::gen::clock`, which binds the name `clock` (D-351), beside `import std::gen`, and calls `clock::duration()`. `std::gen` alone does not bring it into scope. The name `clock` is then taken for the whole module, so a `let`, a parameter or a pattern binding named `clock` is an error, and `import std::gen::clock as …` gives the module another name (§5.2.3, D-062).
- **Written in Cheby.** The module has no kernels. It imports `std::gen`, `std::duration`, `std::int`, `std::list`, `std::time` and `std::time::instant`, and nothing else, so a program that imports it loads those modules and the modules they import, and no other area module's (D-1177, D-2016, D-2018). With wave 2 of property testing its tests hold the test of [`std::property`](../property.md#time) that sleeps inside a case and std's properties of `std::time` and `std::selector`, and for them it imports `std::property`, `std::selector`, `std::channel` and `std::fiber` too, which a program that imports it then loads as well, the last two already loaded by the first two (D-1848, D-2034).
- **Constants.** Its functions run in constants, as those of `std::gen` do, so a constant may hold what `gen::sample` returns (D-1977).
- **Status.** Wave 1 of property testing ships it on native with `std::gen`, and it runs on JS unchanged with M4's JS runtime (D-1847, D-2016).

## `std::duration`

### `duration`

```cheby
pub fn duration() -> gen::Generator<duration::Duration>
```

Gives a `Duration`: spans of either sign, with and without nanoseconds, favoring `duration::zero`, short spans and the two ends of its range. The seconds are drawn as [`gen::int`](../gen.md#int) draws them, so they stay within `int::min_safe` and `int::max_safe` on every target, though a `Duration` on native can hold more (D-1819, D-2012). Shrinking moves toward `duration::zero`.

```cheby
test "duration gives spans" {
  let spans = gen::sample(clock::duration(), 0, 20)
  assert list::all(spans, fn(d) { duration::add(d, duration::zero) == d })
}
```

## `std::time`

### `timestamp`

```cheby
pub fn timestamp() -> gen::Generator<time::Timestamp>
```

Gives a `time::Timestamp`: points from the year 0 to the year 9999, with and without a fraction of a second, favoring the Unix epoch. Shrinking moves toward the Unix epoch. Inside a case of a property `time::now` reads the case's clock, which no generator changes ([`std::time`](../time.md#inside-a-case-of-a-property)).

```cheby
test "timestamp gives points that show and parse back" {
  let points = gen::sample(clock::timestamp(), 0, 50)
  assert list::all(points, fn(stamp) { time::parse(time::show(stamp)) == Ok(stamp) })
}
```

## `std::time::instant`

### `instant`

```cheby
pub fn instant() -> gen::Generator<instant::Instant>
```

Gives an `instant::Instant`: readings at or after the origin, as `instant::from_origin` of a span that is not negative, whose seconds go up to `int::max_safe` on every target (D-1819, D-2012). It favors the origin, and shrinking moves toward it.

```cheby
test "instant gives readings at or after the origin" {
  let origin = instant::from_origin(duration::zero)
  let readings = gen::sample(clock::instant(), 0, 50)
  assert list::all(readings, fn(at) { instant::compare(origin, at) != Greater })
}
```
