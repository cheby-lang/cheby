import assert from "node:assert/strict";
import { test } from "node:test";

import { $drop, $f, $Handle, $ok } from "../rt.mjs";
import * as ffi from "../ffi.mjs";

class Thing extends $Handle {
  constructor(freed) {
    super();
    this.freed = freed;
  }
  $free() {
    this.freed.push(this);
  }
}

test("options, results and lists are built and read", () => {
  assert.equal(ffi.optionGet(ffi.some(3)), 3);
  assert.equal(ffi.optionGet(ffi.none()), undefined);
  assert.equal(ffi.optionGet(ffi.optionGet(ffi.some(ffi.none()))), undefined);
  assert.equal(ffi.resultIsOk(ffi.ok("a")), true);
  assert.equal(ffi.resultGet(ffi.ok("a")), "a");
  assert.equal(ffi.resultIsOk(ffi.err("b")), false);
  assert.equal(ffi.resultGet(ffi.err("b")), "b");
  const array = [1, 2, 3];
  const list = ffi.listNew(array);
  array[0] = 9;
  assert.equal(ffi.listLength(list), 3);
  const got = [0, 1, 2, 3, -1].map((i) => ffi.listGet(list, i));
  assert.deepEqual(got, [1, 2, 3, undefined, undefined]);
  assert.equal(ffi.listLength(ffi.listNew([])), 0);
});

test("bytes are copied in, and floats are boxed", () => {
  const data = Uint8Array.of(1, 2, 3);
  const bytes = ffi.bytesNew(data);
  data[0] = 9;
  assert.deepEqual([...ffi.bytesData(bytes)], [1, 2, 3]);
  assert.equal(ffi.floatGet(ffi.floatNew(0.1)), 0.1);
  assert.equal(ffi.f32Get(ffi.f32New(0.1)), Math.fround(0.1));
});

// @decisions: D-2306
test("a value that a helper keeps is counted", () => {
  const freed = [];
  const thing = new Thing(freed);
  // Built at once, so each level has one holder.
  const inner = ffi.$given(ffi.listNew([ffi.some(thing), ffi.ok(thing)]));
  assert.equal(thing.h, 3);
  // Put in twice: the second place takes a count.
  const some = ffi.some(thing);
  const twice = ffi.$given(ffi.listNew([some, some]));
  assert.equal(some.h, 2);
  $drop(twice);
  assert.equal(thing.h, 3);
  $drop(inner);
  assert.deepEqual([thing.h, freed.length], [1, 0]);
  // An argument that comes back has its own count for the result.
  const argument = $f($ok(thing));
  assert.equal(ffi.$given(argument).h, 2);
  $drop(argument);
  $drop(argument);
  assert.equal(freed.length, 1);
});
