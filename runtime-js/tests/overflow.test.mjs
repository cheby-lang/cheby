// A kernel that meets a full stack leaves every value as it was, and throws the
// host's error, so that the runtime sees a full stack (D-2277).

import assert from "node:assert/strict";
import { closeSync, openSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { $drop, $dup } from "../rt.mjs";
import {
  $listAppend, $listOf, $listPrepend, $listPush, $listSet, $listSlice, $listToArray, $listUncons,
} from "../list.mjs";
import * as file from "../../std/file.mjs";
import * as io from "../../std/io.mjs";
import * as list from "../../std/list.mjs";
import * as map from "../../std/map.mjs";
import { Probe, random } from "./support.mjs";

/**
 * Calls `f` with a little more stack each time, from none, and counts the
 * calls that ended in a full stack.
 */
const atTheEnd = (f) => {
  let left = 300;
  let failed = 0;
  // The size of a frame varies with `pad`, so the stack ends at many places.
  const dive = (pad) => {
    try {
      dive(pad, ...pad);
    } catch {
      // Full; go on from here.
    }
    if (left > 0) {
      left--;
      try {
        f();
      } catch (e) {
        if (!(e instanceof RangeError)) throw e;
        failed++;
      }
    }
  };
  for (let n = 0; n < 6; n++) {
    left = 300;
    dive(new Array(n).fill(0));
  }
  return failed;
};

test("lists", () => {
  const next = random(1);
  let fresh = 0;
  const steps = [
    (x) => $listPush(x, ++fresh),
    (x) => $listPrepend(x, ++fresh),
    (x) => $listSet(x, next(x.n), ++fresh),
    (x) => $listSet(x, next(x.n), ++fresh),
    (x) => $listSlice(x, 1, x.n),
    (x) => $listUncons(x, 0, 1, x.n),
    (x) => $listAppend(x, x),
  ];
  for (const n of [10, 100, 3000]) {
    const first = Array.from({ length: n }, (_, i) => i);
    let pool = [[$listOf(first.slice()), first]];
    const results = [];
    const failed = atTheEnd(() => {
      const [x] = pool[next(pool.length)];
      const y = steps[next(steps.length)](x);
      results[results.length] = y;
    });
    assert.ok(failed > 0);
    assert.deepEqual($listToArray(pool[0][0]), first);
    // What succeeded is whole as well: it goes on working.
    for (const y of results) assert.equal($listToArray(y).length, y.n);
    // Versions on top of each other.
    let x = pool[0][0];
    const versions = [];
    atTheEnd(() => {
      const y = $listSet(x, next(n), ++fresh);
      versions[versions.length] = [x, y, fresh];
      x = y;
    });
    for (const [was, now, item] of versions) {
      const a = $listToArray(was);
      const b = $listToArray(now);
      assert.equal(b.filter((v, i) => v !== a[i]).join(), String(item));
    }
  }
});

test("maps", () => {
  const next = random(2);
  for (const n of [5, 40, 400]) {
    let x = map.new();
    for (let i = 0; i < n; i++) x = map.insert(x, i, i);
    const base = x;
    const versions = [];
    const failed = atTheEnd(() => {
      const i = next(2 * n);
      const action = next(3);
      const y = action === 0 ? map.remove(x, i) : map.insert(x, i, -1 - versions.length);
      versions[versions.length] = [x, y, i, action === 0 ? undefined : -versions.length - 1];
      if (next(2) === 0) x = y;
    });
    assert.ok(failed > 0);
    const whole = (m) => new Map($listToArray(map.to_list(m)).map((p) => [p.f0, p.f1]));
    for (const [was, now, i, v] of versions) {
      const model = whole(was);
      assert.equal(model.size, map.size(was));
      if (v === undefined) model.delete(i);
      else model.set(i, v);
      assert.deepEqual(whole(now), model);
      assert.equal(map.get(now, i).f0, v);
    }
    const start = whole(base);
    for (let i = 0; i < n; i++) assert.equal(start.get(i), i);
  }
});

test("lists and maps of handles change in place all or not at all", () => {
  Probe.live = 0;
  const next = random(3);
  const items = Array.from({ length: 50 }, (_, i) => new Probe(i));
  let x = $listOf(items.slice());
  let m = map.new();
  for (const item of items) {
    const y = map.insert(m, item.id, item);
    $drop(m);
    m = y;
  }
  // The changes lend the collections, whose other count is kept here.
  $dup(m);
  const failed = atTheEnd(() => {
    const i = next(50);
    const y = list.set(x, i, items[i]);
    $drop(y);
    const z = map.insert(m, i, items[i]);
    $drop(z);
  });
  assert.ok(failed > 0);
  assert.deepEqual($listToArray(x), items);
  assert.equal(map.size(m), 50);
  for (let i = 0; i < 50; i++) {
    const found = map.get(m, i);
    assert.equal(found.f0, items[i]);
    $drop(found);
  }
});

test("a full stack is no failure of a stream or a file", () => {
  // Nothing fails here but the stack, so each result is `Ok`, and `atTheEnd`
  // lets no other error pass, such as the one that ends the program.
  const path = join(tmpdir(), `cheby-overflow-${process.pid}`);
  closeSync(openSync(path, "w"));
  const READ = 0;
  const APPEND = 2;
  const reader = file.sys_open(path, READ).f0;
  const writer = file.sys_open(path, APPEND).f0;
  const kernels = {
    eprint: () => io.eprint(""),
    sys_write_stderr: () => io.sys_write_stderr(""),
    sys_write: () => file.sys_write(writer, "x"),
    sys_read_bytes: () => file.sys_read_bytes(reader, 1),
    sys_close: () => {
      const opened = file.sys_open(path, READ);
      const result = opened.t === 0 ? file.sys_close(opened.f0) : opened;
      $drop(opened);
      return result;
    },
  };
  for (const [name, kernel] of Object.entries(kernels)) {
    const results = [];
    const failed = atTheEnd(() => {
      const result = kernel();
      results[results.length] = result;
    });
    assert.ok(failed > 0, name);
    for (const result of results) assert.notEqual(result?.t, 1, name);
  }
  $drop(reader);
  $drop(writer);
  rmSync(path);
});
