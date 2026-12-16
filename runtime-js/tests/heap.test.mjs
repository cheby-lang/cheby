// The kernels of `std::heap` (docs/stdlib/heap.md) against a heap in an array
// written as native's is.

import assert from "node:assert/strict";
import { test } from "node:test";
import { $drop, $dup, $order, $T2 } from "../rt.mjs";
import { $EmptyList, $listOf, $listToArray } from "../list.mjs";
import * as heap from "../../std/heap.mjs";
import { finish, lend, panicOf, Probe, random, suspending } from "./support.mjs";

/** The reference: `before` is called in native's order. */
const up = (a, before) => {
  for (let i = a.length - 1; i > 0; ) {
    const above = (i - 1) >> 1;
    if (!before(a[i], a[above])) return;
    [a[i], a[above]] = [a[above], a[i]];
    i = above;
  }
};
const down = (a, i, n, before) => {
  for (;;) {
    let child = 2 * i + 1;
    if (child >= n) return;
    if (child + 1 < n && before(a[child + 1], a[child])) child++;
    if (!before(a[child], a[i])) return;
    [a[i], a[child]] = [a[child], a[i]];
    i = child;
  }
};
const popped = (a, before) => {
  const last = a.pop();
  if (a.length > 0) {
    a[0] = last;
    down(a, 0, a.length, before);
  }
};

const plain = (name, ...a) => heap[name](...a.slice(0, -1), a.at(-1));
const twin = (name, ...a) => finish(heap[`${name}$s`](...a.slice(0, -1), suspending(a.at(-1))));

for (const [name, call] of [
  ["each kernel", plain],
  ["each twin", twin],
]) {
  for (const max of [false, true]) {
    test(`${name} compares what native compares, max ${max}`, () => {
      const next = random(3);
      let log = [];
      const by = (a, b) => {
        log.push([a.f1, b.f1]);
        return $order(a.f0 - b.f0);
      };
      const before = (a, b) => by(a, b).t === (max ? 2 : 0);
      let id = 0;
      const item = () => new $T2(next(30), ++id);
      const same = (x, a, seen) => {
        assert.deepEqual($listToArray(x), a);
        assert.deepEqual(log, seen);
        log = [];
      };
      const taken = () => {
        const seen = log;
        log = [];
        return seen;
      };
      for (const n of [0, 1, 2, 3, 7, 20, 200]) {
        const a = Array.from({ length: n }, item);
        let x = call("sys_from_list", $listOf(a.slice()), max, by);
        let seen = taken();
        for (let i = (n >> 1) - 1; i >= 0; i--) down(a, i, n, before);
        same(x, a, seen);
        for (let i = 0; i < 100; i++) {
          if (next(2) === 0) {
            const more = item();
            x = call("sys_push", x, more, max, by);
            seen = taken();
            a.push(more);
            up(a, before);
          } else {
            x = call("sys_pop", x, max, by);
            seen = taken();
            popped(a, before);
          }
          same(x, a, seen);
        }
        const all = call("sys_to_list", x, max, by);
        seen = taken();
        const b = a.slice();
        const out = [];
        while (b.length > 0) {
          out.push(b[0]);
          popped(b, before);
        }
        same(all, out, seen);
        assert.deepEqual($listToArray(x), a);
      }
    });
  }
}

test("a heap of handles gives every count back", () => {
  Probe.live = 0;
  const by = (a, b) => {
    const order = $order(a.id - b.id);
    $drop(a);
    $drop(b);
    return order;
  };
  const next = random(8);
  for (let round = 0; round < 50; round++) {
    let x = $EmptyList;
    let kept = $EmptyList;
    let size = 0;
    for (let i = 0; i < 60; i++) {
      if (next(5) === 0) {
        $drop(kept);
        kept = $dup(x);
      }
      if (next(3) > 0) {
        const item = new Probe(next(100));
        x = lend(x, (y) => heap.sys_push(y, item, false, by));
        $drop(item);
        size++;
      } else {
        x = lend(x, (y) => heap.sys_pop(y, false, by));
        size = Math.max(size - 1, 0);
      }
      assert.equal($listToArray(x).length, size);
      for (const item of [...$listToArray(x), ...$listToArray(kept)]) {
        assert.equal(item.freed, false);
      }
    }
    const sorted = heap.sys_to_list(x, false, by);
    const ids = $listToArray(sorted).map((item) => item.id);
    assert.deepEqual(ids, ids.toSorted((a, b) => a - b));
    for (const y of [x, kept, sorted]) $drop(y);
    assert.equal(Probe.live, 0);
  }
});

test("a comparison that panics leaves the heap as it was", () => {
  const x = $listOf([1, 2, 3, 4, 5]);
  const fail = () => {
    throw new Error("no");
  };
  panicOf(() => heap.sys_push(x, 0, false, fail));
  panicOf(() => heap.sys_pop(x, false, fail));
  panicOf(() => heap.sys_from_list(x, false, fail));
  assert.deepEqual($listToArray(x), [1, 2, 3, 4, 5]);
});
