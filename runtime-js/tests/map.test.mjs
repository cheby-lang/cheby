// Maps and sets (docs/stdlib/map.md, docs/stdlib/set.md) against `Map`.

import assert from "node:assert/strict";
import { test } from "node:test";
import { $drop, $dup, $layout, $T2, $type } from "../rt.mjs";
import { $debug, $equal, $hash } from "../generic.mjs";
import { $HashKey, $setHashKey } from "../hash.mjs";
import { $listOf, $listOwning, $listToArray } from "../list.mjs";
import { $mapOf, $mapWithValues, $setOf } from "../map.mjs";
import * as map from "../../std/map.mjs";
import * as set from "../../std/set.mjs";
import { finish, lend, panicOf, Probe, random, suspending } from "./support.mjs";

/** A key whose hash is one of three. */
class Clash {
  constructor(f0) {
    this.t = 0;
    this.f0 = f0;
  }
}
$type(
  Clash,
  $layout("app", "Clash", [{ n: "Clash", f: null, s: "i" }], [
    (a, b) => a.f0 === b.f0,
    (a) => a.f0 % 3,
    (a) => String(a.f0),
  ]),
);

/** Keys of one type: `make(i)` gives a new value each time. */
const kinds = {
  ints: (i) => i,
  strings: (i) => `key ${i}`,
  tuples: (i) => new $T2(i % 7, String(i)),
  "keys that collide": (i) => new Clash(i),
};

const check = (x, model, make, next) => {
  assert.equal(map.size(x), model.size);
  if (next(4) === 0) {
    const pairs = $listToArray(map.to_list(x)).map((p) => [$debug(p.f0), p.f1]);
    const expected = [...model].map(([i, v]) => [$debug(make(i)), v]);
    assert.deepEqual(pairs.sort(), expected.sort());
  } else {
    for (let k = 0; k < 10; k++) {
      const i = next(400);
      const found = map.get(x, make(i));
      assert.equal(found.t === 0 ? found.f0 : undefined, model.get(i));
      assert.equal(map.has_key(x, make(i)), model.has(i));
    }
  }
};

for (const [name, make] of Object.entries(kinds)) {
  test(`maps with ${name} never change, whichever version is used`, () => {
    for (let seed = 1; seed <= 20; seed++) {
      const next = random(seed);
      const pool = [[map.new(), new Map()]];
      const range = seed % 2 === 0 ? 400 : 12;
      const isLinear = seed % 3 === 0;
      for (let step = 0; step < 150; step++) {
        const [x, model] = pool[isLinear ? pool.length - 1 : next(pool.length)];
        let y = x;
        const after = new Map(model);
        const kind = next(5);
        for (let k = next(30); k >= 0; k--) {
          const i = next(range);
          if (kind === 0 || kind === 1) {
            y = map.insert(y, make(i), k);
            after.set(i, k);
          } else if (kind === 2) {
            y = map.remove(y, make(i));
            after.delete(i);
          } else if (kind === 3) {
            const { f0, f1 } = map.pop(y, make(i));
            assert.equal(f0.t === 0 ? f0.f0 : undefined, after.get(i));
            y = f1;
            after.delete(i);
          } else {
            y = map.upsert(y, make(i), (old) => (old.t === 0 ? old.f0 + 1 : 100));
            after.set(i, (after.get(i) ?? 99) + 1);
          }
        }
        check(y, after, make, next);
        if (next(3) === 0) check(x, model, make, next);
        pool.push([y, after]);
        if (pool.length > 10) pool.splice(next(pool.length - 1), 1);
      }
      for (const [x, model] of pool) {
        check(x, model, make, next);
        const entries = [...model].reverse().map(([i, v]) => [make(i), v]);
        const same = $mapOf(entries);
        assert.equal($equal(x, same), true);
        assert.equal($hash(x), $hash(same));
        assert.equal($debug(x), $debug(same));
        // Equal maps have one order, unless keys have equal hashes.
        if (name !== "keys that collide") {
          assert.equal($debug(map.to_list(x)), $debug(map.to_list(same)));
        }
        if (entries.length > 0) {
          const other = map.insert(x, entries[0][0], -1);
          assert.equal($equal(x, other), false);
          assert.notEqual($hash(x), $hash(other));
        }
      }
    }
  });
}

test("a map around new values keeps its keys and its order", () => {
  for (const [name, make] of Object.entries(kinds)) {
    let x = map.new();
    for (let i = 0; i < 300; i++) x = map.insert(x, make(i), i);
    // A past version, whose nodes a newer one has.
    const newer = map.insert(x, make(300), 300);
    const before = $listToArray(map.to_list(x));
    const y = $mapWithValues(x, $listOf(before.map((p) => p.f1 * 2)));
    const after = $listToArray(map.to_list(y));
    assert.deepEqual(
      after.map((p) => [$debug(p.f0), p.f1]),
      before.map((p) => [$debug(p.f0), p.f1 * 2]),
      name,
    );
    assert.equal(map.get(y, make(7)).f0, 14);
    assert.equal(map.get(map.insert(y, make(7), 1), make(7)).f0, 1);
    assert.equal(map.get(y, make(7)).f0, 14);
    assert.equal(map.get(x, make(7)).f0, 7);
    assert.equal(map.size(newer), 301);
  }
  assert.equal(map.size($mapWithValues(map.new(), $listOf([]))), 0);
});

test("a map around new handles owns them", () => {
  const live = Probe.live;
  const old = new Probe(1);
  const x = map.insert(map.new(), 1, old);
  $drop(old);
  const fresh = new Probe(2);
  const list = $listOwning([fresh]);
  const y = $mapWithValues(x, list);
  $drop(list);
  assert.equal(Probe.live, live + 2);
  $drop(x);
  assert.equal(Probe.live, live + 1);
  $drop(y);
  assert.equal(Probe.live, live);
});

test("the first of equal keys stays, with the last value", () => {
  const a = new $T2(1, 2);
  const b = new $T2(1, 2);
  const x = map.from_list($listOf([new $T2(a, "a"), new $T2(b, "b")]));
  assert.equal(map.size(x), 1);
  assert.equal($listToArray(map.keys(x))[0], a);
  assert.equal(map.get(x, b).f0, "b");
  assert.equal($listToArray(map.keys(map.insert(x, b, "c")))[0], a);
  const s = set.from_list($listOf([a, b]));
  assert.equal(set.insert(s, b), s);
  assert.equal(set.sys_get(s, b).f0, a);
  assert.equal(set.sys_get(s, 1).t, 1);
});

test("sets", () => {
  const s = set.from_list($listOf([3, 1, 3, 2]));
  assert.equal(set.size(s), 3);
  assert.equal(set.contains(s, 3), true);
  assert.equal(set.contains(set.remove(s, 3), 3), false);
  assert.equal(set.remove(s, 9), s);
  assert.equal($equal(s, $setOf([1, 2, 3])), true);
  assert.equal($equal(s, $setOf([1, 2, 4])), false);
  assert.equal(set.is_empty(set.new()), true);
  assert.deepEqual($listToArray(set.to_list(s)).sort(), [1, 2, 3]);
});

test("collections made under different hash keys work together", () => {
  const entries = Array.from({ length: 100 }, (_, i) => [`k${i}`, i]);
  const before = $setHashKey(new $HashKey(1, 2));
  try {
    const x = $mapOf(entries);
    const order = $debug(map.keys(x));
    $setHashKey(new $HashKey(3, 4));
    const y = $mapOf(entries);
    // The order depends on the key (D-093).
    assert.notEqual($debug(map.keys(y)), order);
    assert.equal($equal(x, y), true);
    assert.equal($hash(x), $hash(y));
    assert.equal(map.get(map.insert(x, "new", 1), "new").f0, 1);
    assert.equal(map.get(x, "k5").f0, 5);
    // An empty map takes the key of the code that fills it.
    assert.equal($debug(map.insert(map.new(), "a", 1)), $debug($mapOf([["a", 1]])));
  } finally {
    $setHashKey(before);
  }
});

test("a key that holds a function panics, also in an empty map", () => {
  const f = () => 1;
  for (const use of [
    () => map.get(map.new(), f),
    () => map.insert(map.new(), f, 1),
    () => map.remove(map.new(), new $T2(1, f)),
    () => set.insert(set.new(), f),
    () => map.upsert(map.new(), f, () => 1),
  ]) {
    assert.equal(
      panicOf(use).message,
      "equality or hashing reached a function value or a handle",
    );
  }
});

test("upsert hashes the key where native does", () => {
  Probe.live = 0;
  const f = () => 1;
  const full = map.insert(map.new(), 1, 1);
  for (const upsert of [
    map.upsert,
    (m, k, update) => finish(map.upsert$s(m, k, suspending(update))),
  ]) {
    let calls = 0;
    const update = () => {
      calls++;
      return new Probe(1);
    };
    // Before the update when the map has entries.
    panicOf(() => upsert(full, f, update));
    assert.equal(calls, 0);
    // After it when the map is empty, and then the new value is released.
    panicOf(() => upsert(map.new(), f, update));
    assert.equal(calls, 1);
    assert.equal(Probe.live, 0);
  }
});

test("the update of an upsert may use maps, the same one as well", () => {
  let x = map.new();
  for (let i = 0; i < 500; i++) {
    const before = x;
    x = map.upsert(x, i, (old) => {
      assert.equal(old.t, 1);
      let other = before;
      for (let k = 0; k < i % 5; k++) other = map.insert(other, 1000 + k, k);
      return map.size(other);
    });
    assert.equal(map.size(before), i);
    assert.equal(map.get(x, i).f0, i + (i % 5));
  }
  assert.equal(map.size(x), 500);
  assert.equal(map.has_key(x, 1000), false);
});

test("100,000 entries are built, updated and read in little time", () => {
  const n = 100_000;
  const start = performance.now();
  let x = map.new();
  for (let i = 0; i < n; i++) x = map.insert(x, i, i);
  const base = x;
  for (let i = 0; i < n; i++) x = map.upsert(x, i, (old) => old.f0 + 1);
  for (let i = 0; i < 10_000; i++) map.insert(base, i, 0);
  let a = base;
  let b = base;
  for (let i = 0; i < 10_000; i++) {
    a = map.insert(a, i, -1);
    b = map.remove(b, i);
  }
  assert.equal(map.get(a, 5).f0, -1);
  assert.equal(map.get(b, 5).t, 1);
  assert.equal(map.get(base, 5).f0, 5);
  for (let i = 0; i < n; i++) x = map.remove(x, i);
  assert.equal(map.size(x), 0);
  assert.ok(performance.now() - start < 5000);
});

const idOf = (option) => {
  const id = option.t === 0 ? option.f0.id : undefined;
  $drop(option);
  return id;
};

test("maps of handles own their values", () => {
  Probe.live = 0;
  let fresh = 0;
  for (let seed = 1; seed <= 150; seed++) {
    const next = random(seed);
    const pool = [[map.new(), new Map()]];
    const sees = (x, model) => {
      assert.equal(map.size(x), model.size);
      for (let i = 0; i < 40; i++) assert.equal(idOf(map.get(x, i)), model.get(i));
    };
    for (let step = 0; step < 100; step++) {
      const at = next(pool.length);
      let [x, model] = pool[at];
      if (next(2) === 0) $dup(x);
      else pool.splice(at, 1);
      model = new Map(model);
      const i = next(40);
      const kind = next(6);
      if (kind < 2) {
        const v = new Probe(++fresh);
        x = lend(x, (y) => map.insert(y, i, v));
        $drop(v);
        model.set(i, fresh);
      } else if (kind === 2) {
        x = lend(x, (y) => map.remove(y, i));
        model.delete(i);
      } else if (kind === 3) {
        const popped = lend(x, (y) => map.pop(y, i));
        x = $dup(popped.f1);
        assert.equal(idOf($dup(popped.f0)), model.get(i));
        $drop(popped);
        model.delete(i);
      } else {
        const update = (old) => {
          assert.equal(idOf(old), model.get(i));
          return new Probe(++fresh);
        };
        x = lend(x, (y) =>
          kind === 4 ? map.upsert(y, i, update) : finish(map.upsert$s(y, i, suspending(update))),
        );
        model.set(i, fresh);
      }
      sees(x, model);
      pool.push([x, model]);
      while (pool.length > 5) $drop(pool.splice(next(pool.length), 1)[0][0]);
      for (const [y, m] of pool) sees(y, m);
    }
    for (const [x] of pool) {
      const all = map.to_list(x);
      const values = map.values(x);
      $drop(x);
      $drop(all);
      $drop(values);
    }
    assert.equal(Probe.live, 0, `seed ${seed}`);
  }
});

test("an upsert gives its function the only reference to the value", () => {
  const x = map.insert(map.new(), 1, $dup(new Probe(1)));
  let count = 0;
  const y = lend(x, (m) =>
    map.upsert(m, 1, (old) => {
      count = old.f0.h;
      return old.f0;
    }),
  );
  // One for the map, and the two that this test never gave back.
  assert.equal(count, 3);
  assert.equal(y, x);
});

test("an update that panics leaves no entry and no count", () => {
  const live = Probe.live;
  for (const run of [
    (m, f) => map.upsert(m, 1, f),
    (m, f) => finish(map.upsert$s(m, 1, suspending(f))),
  ]) {
    const v = new Probe(1);
    const x = map.insert(map.new(), 1, v);
    $drop(v);
    panicOf(() =>
      run(x, (old) => {
        $drop(old);
        throw new Error("no");
      }),
    );
    assert.equal(map.size(x), 0);
    $drop(x);
    assert.equal(Probe.live, live);
  }
});
