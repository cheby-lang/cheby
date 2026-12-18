// Constant evaluation through the JS back end (D-2448), for a compiler that
// cannot run native code, such as the one in a browser.
//
// The compiler links the initializers of a package's constants into one
// program whose `run` calls `$evaluate`. Each constant has a slot, and the
// code reads a constant through `$cv`, which evaluates it the first time, so
// each constant is evaluated once and a constant that reads another forces
// it, as on native (D-535). Each evaluation has its constant's hash seed
// (D-538). `$evaluate` gives JSON: the value of each constant as a graph of
// objects, children first, or the first failure, which the compiler reports
// as native evaluation does (E0069, E0075, E0077, E0081).
//
// The program's std kernels that may not run at compile time are replaced by
// functions that call `$effect` (D-537).

import { $Bytes } from "./bytes.mjs";
import { $HashKey, $setHashKey } from "./hash.mjs";
import { $EmptyList, $List, $listToArray } from "./list.mjs";
import { $Map, $Set, $mapKeys, $mapValues } from "./map.mjs";
import {
  $Dyn,
  $Equal,
  $F32,
  $Float,
  $Greater,
  $Handle,
  $Less,
  $None,
  $Option,
  $Order,
  $Panic,
  $Result,
  $T,
  $TN,
  $bounceS,
  $isStackOverflow,
} from "./rt.mjs";

const PENDING = 0;
const RUNNING = 1;
const DONE = 2;
const FAILED = 3;

/** The slot of each constant by its path. */
const slots = new Map();

/** Why an evaluation stopped: the compiler's diagnostic says it. */
class Failure {
  constructor(kind, at, message, location) {
    this.kind = kind;
    this.at = at;
    this.message = message;
    this.location = location;
  }
}

/** The slot of the constant `path`, whose initializer is the function `init`. */
export const $slot = (init, path, seed) => {
  let slot = slots.get(path);
  if (slot === undefined) {
    slot = { init, path, seed, state: PENDING, value: undefined };
    slots.set(path, slot);
  }
  return slot;
};

/** The value of the constant of `slot`, which is evaluated when first read. */
export const $cv = (slot) => {
  switch (slot.state) {
    case DONE:
      return slot.value;
    case RUNNING:
      throw new Failure("cycle", slot.path);
    case FAILED:
      throw new Failure("failed", slot.path);
  }
  slot.state = RUNNING;
  const before = $setHashKey(keyOf(slot.seed));
  try {
    let value = call(slot.init);
    // A float constant holds its number, not its box.
    if (value instanceof $Float || value instanceof $F32) value = value.v;
    slot.value = value;
    slot.state = DONE;
    return value;
  } catch (e) {
    slot.state = FAILED;
    throw failureOf(e, slot.path);
  } finally {
    $setHashKey(before);
  }
};

/** When the top-level evaluation under way must end, from `Date.now()`. */
let deadline = Infinity;
let ticks = 0;

/**
 * Ends an evaluation past its deadline (D-2458). The code of the package calls
 * it at each function entry and each turn of a loop, and it reads the clock
 * once in 1024 calls.
 */
export const $tick = () => {
  if (++ticks < 1024) return;
  ticks = 0;
  if (Date.now() > deadline) throw new Failure("time", null);
};

/** Ends an evaluation that reached a kernel with an effect, `name`. */
export const $effect = (name) => {
  throw new Failure("effect", null, name);
};

/** Runs `f`, which takes nothing, to its end. A wait is an effect. */
const call = (f) => {
  let r = f.g === undefined ? f() : finish(f.g());
  if (r === $T) r = finish($bounceS());
  return r;
};

const finish = (it) => {
  const r = it.next();
  if (!r.done) throw new Failure("effect", null, "a wait");
  return r.value;
};

/** The hash key of a seed of 64 bits. */
const keyOf = (seed) => new $HashKey(Number(seed & 0xffffffffn), Number(seed >> 32n));

/** What `e` thrown while `path` was evaluated says to the compiler. */
const failureOf = (e, path) => {
  if (e instanceof Failure) {
    if (e.at === null) e.at = path;
    return e;
  }
  if (e instanceof $Panic) return new Failure("panic", path, e.message, e.location);
  if ($isStackOverflow(e)) return new Failure("overflow", path);
  const text = e instanceof Error && typeof e.stack === "string" ? e.stack : String(e);
  return new Failure("error", path, text);
};

/**
 * Evaluates the constants of `list`, each `[path, init, seed, limit]`, in
 * order, and gives JSON: `{ values }`, a graph per constant, or `{ failed }`,
 * every failure, as native evaluation reports them (D-2458). A top-level
 * evaluation, which includes the constants it forces, has `limit`
 * milliseconds (D-536): `top` names the one that ran out of time. One that
 * reads a constant that failed before fails without a failure of its own.
 */
export const $evaluate = (list) => {
  const failed = [];
  for (const [path, init, seed, limit] of list) {
    const slot = $slot(init, path, seed);
    if (slot.state !== PENDING) continue;
    deadline = Date.now() + limit;
    try {
      $cv(slot);
    } catch (e) {
      const { kind, at, message, location } = failureOf(e, null);
      if (kind !== "failed") failed.push({ kind, at, top: path, message, location });
    } finally {
      deadline = Infinity;
    }
  }
  if (failed.length > 0) return JSON.stringify({ failed });
  const values = list.map(([path]) => graph(slots.get(path).value));
  const opaque = values.findIndex((value) => value.opaque !== undefined);
  if (opaque !== -1) {
    const { opaque: what } = values[opaque];
    return JSON.stringify({ failed: { kind: "undescribed", at: list[opaque][0], message: what } });
  }
  return JSON.stringify({ values });
};

// The value of a constant as JSON. A reference is `null` for Nil, a Bool,
// `{ n }` for a number with the hex of its bits, `{ b }` for a BigInt, one of
// "none", "less", "equal", "greater" and "empty", or the index of an object.
// An object comes after the objects that it holds.

const view = new DataView(new ArrayBuffer(8));
const bits = (x) => {
  view.setFloat64(0, x);
  return view.getBigUint64(0).toString(16);
};
const bits32 = (x) => {
  view.setFloat32(0, x);
  return view.getUint32(0).toString(16);
};

/** The reference to `v` when it is no object, or undefined. */
const immediate = (v) => {
  switch (typeof v) {
    case "undefined":
      return null;
    case "boolean":
      return v;
    case "number":
      return { n: bits(v) };
    case "bigint":
      return { b: v.toString() };
  }
  if (v === $None) return "none";
  if (v === $Less) return "less";
  if (v === $Equal) return "equal";
  if (v === $Greater) return "greater";
  if (v === $EmptyList) return "empty";
  return undefined;
};

/** What a field of a declared type holds, by the letter of its layout. */
const raw = (letter, v) => {
  switch (letter) {
    case "i":
      return { n: bits(v) };
    case "l":
      return { b: v.toString() };
    case "b":
      return v;
    case "f":
      return { f: bits(v) };
    case "s":
      return { s: bits32(v) };
  }
  throw new Error(`a field of the kind "${letter}"`);
};

/** The object `v`: its JSON without its parts, and its parts. */
const parts = (v) => {
  if (typeof v === "string") return [{ k: "str", v }, []];
  if (typeof v === "function") return [{ opaque: "a function" }, []];
  if (v instanceof $Float) return [{ k: "float", v: bits(v.v) }, []];
  if (v instanceof $F32) return [{ k: "f32", v: bits32(v.v) }, []];
  if (v instanceof $Bytes) {
    const hex = Array.from(v.u.subarray(v.s, v.s + v.n), (b) => b.toString(16).padStart(2, "0"));
    return [{ k: "bytes", v: hex.join("") }, []];
  }
  if (v instanceof $List) return [{ k: "list" }, $listToArray(v)];
  if (v instanceof $Map) {
    const keys = $listToArray($mapKeys(v));
    const values = $listToArray($mapValues(v));
    return [{ k: "map" }, keys.flatMap((key, i) => [key, values[i]])];
  }
  if (v instanceof $Set) return [{ k: "set" }, $listToArray($mapKeys(v))];
  if (v instanceof $Option) return [{ k: "some" }, [v.f0]];
  if (v instanceof $Result) return [{ k: v.t === 0 ? "ok" : "err" }, [v.f0]];
  if (v instanceof $Order) return [{ opaque: "an unknown order" }, []];
  if (v instanceof $TN) return [{ k: "tuple" }, v.a];
  if (v instanceof $Dyn) return [{ opaque: "a `dyn` value" }, []];
  if (v instanceof $Handle) return [{ opaque: "a handle" }, []];
  const tuple = v.$n;
  if (typeof tuple === "number") {
    return [{ k: "tuple" }, Array.from({ length: tuple }, (_, i) => v[`f${i}`])];
  }
  const layout = v.$l;
  if (layout !== undefined) {
    const kinds = layout.k[v.t]?.s;
    if (kinds === undefined) return [{ opaque: "an object without a layout" }, []];
    const fields = [];
    const held = [];
    for (let i = 0; i < kinds.length; i++) {
      const field = v[`f${i}`];
      if (kinds[i] === "v") {
        fields.push(null);
        held.push(field);
      } else {
        fields.push({ raw: raw(kinds[i], field) });
      }
    }
    return [{ k: "ctor", t: v.t, f: fields }, held];
  }
  return [{ opaque: `a value the compiler cannot describe: ${String(v)}` }, []];
};

/** The graph of the value `root`, walked without recursion. */
const graph = (root) => {
  const objects = [];
  const seen = new Map();
  let opaque;
  const known = (v) => immediate(v) ?? seen.get(v);
  const first = known(root);
  if (first !== undefined) return { root: first, objects };
  const stack = [{ v: root, made: parts(root), at: 0, refs: [] }];
  for (;;) {
    const frame = stack[stack.length - 1];
    const [json, held] = frame.made;
    if (frame.at < held.length) {
      const part = held[frame.at++];
      const ref = known(part);
      if (ref === undefined) {
        stack.push({ v: part, made: parts(part), at: 0, refs: [] });
      } else {
        frame.refs.push(ref);
      }
      continue;
    }
    stack.pop();
    if (json.opaque !== undefined) opaque ??= json.opaque;
    const object = { ...json };
    if (json.k === "ctor") {
      let next = 0;
      object.f = json.f.map((field) => (field === null ? frame.refs[next++] : field));
    } else if (held.length > 0 || json.k === "list" || json.k === "map" || json.k === "set" || json.k === "tuple") {
      object.p = frame.refs;
    }
    const index = objects.length;
    objects.push(object);
    if (typeof frame.v !== "string") seen.set(frame.v, index);
    if (stack.length === 0) return opaque === undefined ? { root: index, objects } : { opaque };
    stack[stack.length - 1].refs.push(index);
  }
};
