// What the tests of values and collections share.

import assert from "node:assert/strict";
import { $drop, $Handle } from "../rt.mjs";

/** Numbers from a seed, so that a failure can be run again. */
export const random = (seed) => (n) => {
  seed = (Math.imul(seed, 1664525) + 1013904223) | 0;
  return (seed >>> 8) % n;
};

/** The message and the location of the panic that `f` ends with. */
export const panicOf = (f) => {
  try {
    f();
  } catch (e) {
    return e;
  }
  return assert.fail("no panic");
};

/** A handle that knows whether it was released, and may be only once. */
export class Probe extends $Handle {
  constructor(id) {
    super();
    this.id = id;
    this.freed = false;
    Probe.live++;
  }
  $free() {
    assert.equal(this.freed, false, "released twice");
    this.freed = true;
    Probe.live--;
  }
}
Probe.live = 0;
Probe.prototype.$name = "Probe";

/**
 * Calls the kernel `f` with `x`, which it borrows, and drops `x`, as generated
 * code does at the last use of a value. Who still needs `x` passes `$dup(x)`.
 */
export const lend = (x, f) => {
  const r = f(x);
  $drop(x);
  return r;
};

/** `by` as a function value that suspends in each call. */
export const suspending = (by) => {
  const f = () => assert.fail("a suspending function was called plainly");
  f.g = function* (...a) {
    yield;
    return by(...a);
  };
  return f;
};

/** Runs a generator to its end and returns its value. */
export const finish = (g) => {
  for (;;) {
    const { done, value } = g.next();
    if (done) return value;
  }
};
