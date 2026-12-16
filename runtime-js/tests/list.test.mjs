// Lists (docs/stdlib/list.md) against arrays.

import assert from "node:assert/strict";
import { test } from "node:test";
import { $drop, $dup, $order, $T2 } from "../rt.mjs";
import { $equal } from "../generic.mjs";
import {
  $EmptyList, $listAppend, $listAt, $listGet, $listHead, $listLength, $listOf, $listOwning,
  $listPrepend, $listPush, $listSet, $listSlice, $listSliceOwned, $listToArray, $listUncons,
  $listUnconsOwned, $listUpdate,
} from "../list.mjs";
import * as list from "../../std/list.mjs";
import { finish, lend, panicOf, Probe, random, suspending } from "./support.mjs";

/** Checks that `x` has the elements of `model`, one way or the other. */
const check = (x, model, next) => {
  assert.equal($listLength(x), model.length);
  if (next(3) === 0) {
    assert.deepEqual($listToArray(x), model);
  } else {
    const step = model.length > 200 ? 1 + next(40) : 1;
    for (let i = 0; i < model.length; i += step) assert.equal($listGet(x, i), model[i]);
  }
};

let fresh = 1_000_000;

/** Each takes a list, its model and `next`, and returns the pair after it. */
const operations = {
  push: (x, m) => [$listPush(x, ++fresh), [...m, fresh]],
  prepend: (x, m) => [$listPrepend(x, ++fresh), [fresh, ...m]],
  set(x, m, next) {
    m = m.slice();
    for (let k = next(20); k >= 0 && m.length > 0; k--) {
      const i = next(m.length);
      x = $listSet(x, i, ++fresh);
      m[i] = fresh;
    }
    return [x, m];
  },
  append(x, m, next, pool) {
    const [y, other] = pool[next(pool.length)];
    return m.length + other.length > 20_000 ? [x, m] : [$listAppend(x, y), m.concat(other)];
  },
  slice(x, m, next) {
    const start = next(m.length + 1);
    const end = start + next(m.length + 1 - start);
    return [$listSlice(x, start, end), m.slice(start, end)];
  },
  first(x, m, next) {
    const n = next(Math.min(m.length, 70) + 1);
    for (let i = 0; i < n; i++) {
      x = $listUncons(x, 0, 1, x.n);
      assert.equal($listHead(), m[i]);
    }
    return [x, m.slice(n)];
  },
  last(x, m, next) {
    const n = next(Math.min(m.length, 70) + 1);
    for (let i = 1; i <= n; i++) {
      x = $listUncons(x, x.n - 1, 0, x.n - 1);
      assert.equal($listHead(), m[m.length - i]);
    }
    return [x, m.slice(0, m.length - n)];
  },
  update(x, m, next) {
    if (m.length < 2) return [x, m];
    const n = m.length + next(3) - 1;
    const places = [...new Set(Array.from({ length: next(6) }, () => next(n)))];
    if (n > m.length && !places.includes(m.length)) places.push(m.length);
    const values = places.map(() => ++fresh);
    m = m.slice(0, n);
    places.forEach((place, i) => (m[place] = values[i]));
    return [$listUpdate(x, places, values, n, undefined), m];
  },
};

const steps = Object.values(operations);

for (const [name, pick] of [
  ["the newest version", (next, n) => n - 1],
  ["any version", (next, n) => next(n)],
]) {
  test(`lists are arrays that never change, with operations on ${name}`, () => {
    for (let seed = 1; seed <= 120; seed++) {
      const next = random(seed);
      const long = Array.from({ length: seed % 3 === 0 ? next(5000) : next(60) }, (_, i) => i);
      const pool = [
        [$EmptyList, []],
        [seed % 2 === 0 ? $listOf(long.slice()) : $listOwning(long.slice()), long],
      ];
      for (let i = 0; i < 200; i++) {
        const [x, m] = pool[pick(next, pool.length)];
        const after = steps[next(steps.length)](x, m, next, pool);
        check(...after, next);
        if (next(3) === 0) check(x, m, next);
        pool.push(after);
        if (pool.length > 12) pool.splice(next(pool.length - 1), 1);
      }
      for (const [x, m] of pool) check(x, m, next);
    }
  });
}

test("a list of 100,000 is used as a stack, a queue and an array in little time", () => {
  const n = 100_000;
  const start = performance.now();
  let x = $EmptyList;
  for (let i = 0; i < n; i++) x = $listPush(x, i);
  const base = x;
  for (let i = 0; i < n; i++) x = $listSet(x, (i * 7919) % n, i);
  for (let i = 0; i < n; i++) x = $listUncons($listPush(x, i), 0, 1, n + 1);
  for (let i = 0; i < n; i++) x = $listPrepend($listUncons(x, 0, 1, n), i);
  for (let i = 0; i < n; i++) x = $listPush($listUncons(x, n - 1, 0, n - 1), i);
  // Every change starts from the same version.
  for (let i = 0; i < 10_000; i++) $listSet(base, i, 0);
  for (let i = 0; i < 10_000; i++) $listPush(base, 0);
  for (let i = 0; i < 10_000; i++) $listPrepend(base, 0);
  // Two versions that take turns.
  let a = base;
  let b = base;
  for (let i = 0; i < 10_000; i++) {
    a = $listSet(a, i, 1);
    b = $listSet(b, i, 2);
    assert.equal($listGet(a, i) + $listGet(b, i), 3);
  }
  assert.equal($listGet(base, 5), 5);
  // One copy of the list for each change would take more than ten seconds.
  assert.ok(performance.now() - start < 5000);
});

test("a short slice of a long list does not keep it", () => {
  const x = $listOf(Array.from({ length: 1000 }, (_, i) => i));
  assert.ok($listSlice(x, 500, 510).a.length < 100);
});

/** The elements of `x` as the ids of probes. */
const ids = (x) => $listToArray(x).map((item) => item.id);

/**
 * Each takes a list, which it consumes, its ids and `next`, and returns the
 * pairs of a list and its ids that are left.
 */
const ownedOperations = {
  push: (x, m) => [[$listPush(x, new Probe(++fresh)), [...m, fresh]]],
  prepend: (x, m) => [[$listPrepend(x, new Probe(++fresh)), [fresh, ...m]]],
  set(x, m, next) {
    if (m.length === 0) return [[x, m]];
    const i = next(m.length);
    return [[$listSet(x, i, new Probe(++fresh)), m.with(i, fresh)]];
  },
  first(x, m) {
    if (m.length === 0) return [[x, m]];
    const rest = $listUnconsOwned(x, 0, 1, m.length);
    const head = $listHead();
    assert.equal(head.id, m[0]);
    $drop(head);
    return [[rest, m.slice(1)]];
  },
  last(x, m) {
    const n = m.length - 1;
    if (n < 0) return [[x, m]];
    const rest = $listUnconsOwned(x, n, 0, n);
    const head = $listHead();
    assert.equal(head.id, m[n]);
    $drop(head);
    return [[rest, m.slice(0, n)]];
  },
  slice(x, m, next) {
    const start = next(m.length + 1);
    const end = start + next(m.length + 1 - start);
    return [[$listSliceOwned(x, start, end), m.slice(start, end)]];
  },
  kernels(x, m, next) {
    const item = new Probe(++fresh);
    const i = next(m.length + 1);
    x = lend(x, (y) => list.set(y, i, item));
    if (i < m.length) m = m.with(i, fresh);
    x = lend(x, (y) => list.push(y, item));
    x = lend(x, (y) => list.prepend(y, item));
    $drop(item);
    return [[x, [fresh, ...m, fresh]]];
  },
  split(x, m, next) {
    const i = next(m.length + 1);
    const halves = lend(x, (y) => list.split_at(y, i));
    const front = $dup(halves.f0);
    const back = $dup(halves.f1);
    $drop(halves);
    return [
      [front, m.slice(0, i)],
      [back, m.slice(i)],
    ];
  },
  double(x, m) {
    if (m.length > 200) return [[x, m]];
    return [[lend(x, (y) => list.append(y, y)), [...m, ...m]]];
  },
};

test("lists of handles own their elements", () => {
  Probe.live = 0;
  const all = Object.values(ownedOperations);
  for (let seed = 1; seed <= 150; seed++) {
    const next = random(seed);
    const pool = [[$EmptyList, []]];
    for (let i = 0; i < 150; i++) {
      const at = next(pool.length);
      const [x, m] = pool[at];
      if (next(2) === 0) $dup(x);
      else pool.splice(at, 1);
      for (const [y, after] of all[next(all.length)](x, m, next)) {
        assert.deepEqual(ids(y), after);
        pool.push([y, after]);
      }
      while (pool.length > 6) $drop(pool.splice(next(pool.length), 1)[0][0]);
      for (const [y, n] of pool) assert.deepEqual(ids(y), n);
    }
    for (const [x] of pool) $drop(x);
    assert.equal(Probe.live, 0, `seed ${seed}`);
  }
});

test("a counted list that nothing else uses changes in place", () => {
  Probe.live = 0;
  let x = $EmptyList;
  for (let i = 0; i < 10; i++) x = $listPush(x, new Probe(i));
  const y = $listSet(x, 3, new Probe(100));
  assert.equal(y, x);
  assert.equal(Probe.live, 10);
  const z = lend(y, (xs) => list.slice(xs, 2, 5));
  assert.deepEqual(ids(z), [2, 100, 4]);
  assert.equal(Probe.live, 3);
  $drop(z);
  assert.equal(Probe.live, 0);
});

test("the bounds of every kernel follow list.md", () => {
  const x = $listOf([1, 2, 3]);
  const text = (xs) => $listToArray(xs).join();
  assert.equal(list.get(x, -1).t, 1);
  assert.equal(list.get(x, 3).t, 1);
  assert.equal(list.get(x, 2).f0, 3);
  assert.equal(list.set(x, 3, 9), x);
  assert.equal(list.set(x, -1, 9), x);
  for (const [start, end, expected] of [
    [-5, 2, "1,2"],
    [1, 99, "2,3"],
    [2, 1, ""],
    [5, 9, ""],
    [0, 3, "1,2,3"],
    [-9007199254740991, 9007199254740991, "1,2,3"],
  ]) {
    assert.equal(text(list.slice(x, start, end)), expected);
  }
  assert.equal(text(list.take(x, -1)), "");
  assert.equal(text(list.take(x, 5)), "1,2,3");
  assert.equal(text(list.drop(x, -1)), "1,2,3");
  assert.equal(text(list.drop(x, 5)), "");
  for (const [at, front, back] of [
    [-1, "", "1,2,3"],
    [1, "1", "2,3"],
    [9, "1,2,3", ""],
  ]) {
    const { f0, f1 } = list.split_at(x, at);
    assert.deepEqual([text(f0), text(f1)], [front, back]);
  }
});

test("unique keeps the first of equal elements", () => {
  const x = $listOf([new $T2(1, "a"), new $T2(2, "a"), new $T2(1, "a")]);
  const y = list.unique(x);
  assert.equal($listLength(y), 2);
  assert.equal($listAt(y, 0), $listAt(x, 0));
  const z = $listOf([1, 2, 3]);
  assert.equal(list.unique(z), z);
  panicOf(() => list.unique($listOf([() => 1, () => 1])));
});

test("sort_with is stable and calls `by` as its twin does", () => {
  const next = random(9);
  for (const n of [0, 1, 2, 3, 10, 100, 1000]) {
    const items = Array.from({ length: n }, (_, i) => new $T2(next(20), i));
    const calls = [];
    const by = (a, b) => {
      calls.push(`${a.f1} ${b.f1}`);
      return $order(a.f0 - b.f0);
    };
    const sorted = list.sort_with($listOf(items.slice()), by);
    assert.deepEqual(
      $listToArray(sorted),
      items.toSorted((a, b) => a.f0 - b.f0 || a.f1 - b.f1),
    );
    const first = calls.splice(0);
    const again = finish(list.sort_with$s($listOf(items.slice()), suspending(by)));
    assert.equal($equal(again, sorted), true);
    assert.deepEqual(calls, first);
  }
});

test("sorting handles gives every count back", () => {
  Probe.live = 0;
  const by = (a, b) => {
    const order = $order(a.id - b.id);
    $drop(a);
    $drop(b);
    return order;
  };
  const x = $listOf([5, 3, 8, 1].map((id) => new Probe(id)));
  const y = list.sort_with(x, by);
  assert.deepEqual(ids(y), [1, 3, 5, 8]);
  $drop(x);
  assert.equal(Probe.live, 4);
  $drop(y);
  assert.equal(Probe.live, 0);
  const z = $listOf([2, 1, 3].map((id) => new Probe(id)));
  panicOf(() =>
    list.sort_with(z, (a, b) => {
      $drop(a);
      $drop(b);
      throw new Error("no");
    }),
  );
  $drop(z);
  assert.equal(Probe.live, 0);
});
