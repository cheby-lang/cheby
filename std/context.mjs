// The kernels of std/context.cheby (§10.9). A fiber's bindings are an array
// that nothing changes: a program has few keys, so a copy for each binding
// and a search from its start are faster than a map.

import { $drop, $dup, $f, $Handle, $world } from "../runtime-js/rt.mjs";
import { $noBindings, derive, popStream, pushStream, self } from "../runtime-js/sched.mjs";

/** The bindings `a`, each with the identity `k` of its key and the value `v`. */
class Bindings {
  constructor(a) {
    this.a = a;
  }
  $parts(f) {
    for (const { v } of this.a) f(v);
  }
}

/**
 * Whether two identities are of one key: the hash, the path of the constant
 * and the text of the type (D-1572). A constant's identity is one object, so
 * the first test finds nearly every key.
 */
const isSame = (a, b) => a === b || (a.f0 === b.f0 && a.f1 === b.f1 && a.f2 === b.f2);

const find = (identity) => {
  for (const binding of self().ctx.a) if (isSame(binding.k, identity)) return binding;
  return null;
};

/** Whether the running fiber's context has a value for the key. */
export const isBound = (identity) => find(identity) !== null;

export const sys_get = (identity, fallback) => {
  const binding = find(identity);
  return $dup(binding === null ? fallback : binding.v);
};

export const sys_bind = (identity, value) => {
  const fiber = self();
  const outer = fiber.ctx;
  const a = [{ k: identity, v: $dup(value) }];
  for (const binding of outer.a) {
    if (!isSame(binding.k, identity)) {
      $dup(binding.v);
      a.push(binding);
    }
  }
  // The count of the outer bindings goes from the fiber to the result.
  fiber.ctx = $f(new Bindings(a));
  return outer;
};

export const sys_restore = (outer) => {
  const fiber = self();
  const { ctx } = fiber;
  fiber.ctx = $dup(outer);
  $drop(ctx);
};

/** A captured context: the bindings, and the seeded stream or none. */
class Context extends $Handle {
  constructor(bindings, streamOn, streamState) {
    super();
    this.bindings = bindings;
    this.streamOn = streamOn;
    this.streamState = streamState;
  }
  $free() {
    $drop(this.bindings);
  }
}
Context.prototype.$name = "Context";

/** A capture counts as a spawn of the fiber (D-1567). */
export const sys_capture = () => {
  const fiber = self();
  const { streamOn, streamState, spawns } = fiber;
  const state = streamOn ? derive(streamState, spawns + 1) : 0n;
  const captured = new Context($dup(fiber.ctx), streamOn, state);
  if (streamOn) fiber.spawns = spawns + 1;
  return captured;
};

/**
 * In a case of a property a context without a stream gets one of the fiber's,
 * so that what the code inside draws is replayed with the case (D-1814).
 */
export const sys_enter = (captured) => {
  const fiber = self();
  const bindings = $dup(captured.bindings);
  if ($world.current !== null && !captured.streamOn && fiber.streamOn) {
    pushStream(true, derive(fiber.streamState, ++fiber.spawns));
  } else {
    pushStream(captured.streamOn, captured.streamState);
  }
  const outer = fiber.ctx;
  fiber.ctx = bindings;
  return outer;
};

export const sys_leave = (outer) => {
  popStream();
  sys_restore(outer);
};

export const sys_empty = () => new Context($noBindings, false, 0n);
