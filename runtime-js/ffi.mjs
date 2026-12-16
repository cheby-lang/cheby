// The module "cheby:ffi": what foreign code reads and builds Cheby values
// with (§12.5.2, D-2265). It mirrors `cheby.h`.
//
// Foreign code counts no references, as JS has no place where it would. So a
// value that a helper reads is borrowed from the one it was read from, and a
// helper that keeps a value in another takes a count of its own, except for
// one that a helper has just built: that one's first count has no holder yet.

import { $bytes, $u8 } from "./bytes.mjs";
import { $listAt, $listLength, $listOf } from "./list.mjs";
import { $dup, $err, $F32, $f, $flagged, $Float, $None, $ok, $some } from "./rt.mjs";

/** The flagged values that a helper built and nothing holds yet. */
const unheld = new WeakSet();

/** `v` with a count for its new holder. */
const held = (v) => ($flagged(v) && !unheld.delete(v) ? $dup(v) : v);

/** The new value `v`, which holds counts of its parts. */
const built = (v) => {
  if ($flagged(v)) unheld.add(v);
  return v;
};

/** The result `v` of a foreign function, with the count that its caller gets. */
export const $given = held;

export const some = (v) => built($f($some(held(v))));

export const none = () => $None;

/** The payload of `o`, or `undefined` for `None`. */
export const optionGet = (o) => o.f0;

export const ok = (v) => built($f($ok(held(v))));

export const err = (e) => built($f($err(held(e))));

export const resultIsOk = (r) => r.t === 0;

/** The payload of `r`, of either variant. */
export const resultGet = (r) => r.f0;

/** A list of the elements of `array`, which stays the caller's. */
export const listNew = (array) => built($listOf(Array.from(array, held)));

export const listLength = $listLength;

/** The element at `i`, or `undefined` when there is none. */
export const listGet = (list, i) => (i >= 0 && i < $listLength(list) ? $listAt(list, i) : undefined);

/** `Bytes` with a copy of `u8`. */
export const bytesNew = (u8) => $bytes(new Uint8Array(u8));

/** The bytes of `bytes`, which must not be written to. */
export const bytesData = $u8;

/** A `Float` in a generic position, such as an element of a list (D-2264). */
export const floatNew = (x) => new $Float(x);

export const floatGet = (v) => v.v;

/** An `F32` in a generic position: the nearest one to `x`. */
export const f32New = (x) => new $F32(Math.fround(x));

export const f32Get = (v) => v.v;
