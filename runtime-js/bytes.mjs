// `Bytes`: an immutable sequence of bytes, as a part of a `Uint8Array` that
// other values may share.
//
// A slice shares the array, so it costs nothing but the new value. An append
// writes behind the value's last byte when nobody has written there yet, and
// copies otherwise. The bytes of a value never change, and a run of appends
// costs amortized O(1) per byte, as on native, without knowing whether the
// value is shared (D-316).

import { $hex2 } from "./string.mjs";

/** How much of an array is taken, for the values that share it. */
class Room {
  constructor(used) {
    this.used = used;
  }
}

/**
 * The bytes `u[s]` to `u[s + n - 1]`. `room` is the array's `Room`, or null
 * when nothing may be written behind them.
 */
export class $Bytes {
  constructor(u, s, n, room) {
    this.u = u;
    this.s = s;
    this.n = n;
    this.room = room;
  }

  /** For `==` in generic.mjs: 0 when `other` holds the same bytes. */
  $equal(other) {
    return $bytesEqual(this, other) ? 0 : 1;
  }

  /** For hashing in generic.mjs: the length, and four bytes to a word. */
  $hash(h) {
    const { u, s, n } = this;
    const end = s + n;
    h.word(n);
    let i = s;
    for (; i + 4 <= end; i += 4) {
      h.word(u[i] | (u[i + 1] << 8) | (u[i + 2] << 16) | (u[i + 3] << 24));
    }
    let last = 0;
    for (; i < end; i++) last = (last << 8) | u[i];
    h.word(last);
  }

  /** For debug text in generic.mjs (D-388). */
  $debug(p) {
    const { u, s, n } = this;
    const parts = [];
    for (let i = s; i < s + n; i++) parts.push("0x" + $hex2(u[i]));
    p.text(`bytes::from_list([${parts.join(", ")}])`);
  }
}

export const $emptyBytes = new $Bytes(new Uint8Array(0), 0, 0, null);

/**
 * `Bytes` over `u`, which nobody may write to afterwards. A Node `Buffer`
 * becomes a plain array over the same memory, so that engines see one kind
 * of array in a `Bytes`.
 */
export const $bytes = (u) => {
  const n = u.length;
  if (n === 0) return $emptyBytes;
  if (Object.getPrototypeOf(u) === Uint8Array.prototype) return new $Bytes(u, 0, n, null);
  return new $Bytes(new Uint8Array(u.buffer, u.byteOffset, n), 0, n, null);
};

/** The bytes of `b` as an array of their own length. Nobody may write to it. */
export const $u8 = (b) => {
  const { u, s, n } = b;
  return s === 0 && n === u.length ? u : u.subarray(s, s + n);
};

/** Whether `a` and `b` hold the same bytes. */
export const $bytesEqual = (a, b) => {
  const { n } = a;
  if (n !== b.n) return false;
  if (a === b) return true;
  const { u, s } = a;
  const { u: v, s: t } = b;
  for (let i = 0; i < n; i++) if (u[s + i] !== v[t + i]) return false;
  return true;
};

// Below it a loop copies faster than a call of the host does.
const SHORT_COPY = 32;

const copy = (to, at, u, s, n) => {
  if (n > SHORT_COPY) to.set(s === 0 && n === u.length ? u : u.subarray(s, s + n), at);
  else for (let i = 0; i < n; i++) to[at + i] = u[s + i];
};

const LEAST_ROOM = 16;

/**
 * `b` followed by `k` bytes that the caller writes at once, before anyone
 * sees the result: at `$end(r) - k` of its array.
 */
export const $grown = (b, k) => {
  const { u, s, n, room } = b;
  const end = s + n;
  if (room !== null && room.used === end && end + k <= u.length) {
    const r = new $Bytes(u, s, n + k, room);
    room.used = end + k;
    return r;
  }
  const to = new Uint8Array(Math.max(2 * n, n + k, LEAST_ROOM));
  copy(to, 0, u, s, n);
  return new $Bytes(to, 0, n + k, new Room(n + k));
};

/** The index behind the last byte of `b` in its array. */
export const $end = (b) => b.s + b.n;

/** `a` followed by `b`. */
export const $append = (a, b) => {
  const k = b.n;
  if (k === 0) return a;
  if (a.n === 0) return b;
  const r = $grown(a, k);
  copy(r.u, $end(r) - k, b.u, b.s, k);
  return r;
};

// A part of an array is copied when it is short and the array is not. A few
// bytes then do not keep a large array alive, and the copy costs O(1).
const SHORT_PART = 4096;

/** The bytes of `b` from `start` up to `end`, both in range. */
export const $part = (b, start, end) => {
  const n = end - start;
  if (n <= 0) return $emptyBytes;
  if (n === b.n) return b;
  const { u } = b;
  const s = b.s + start;
  if (n > SHORT_PART || 4 * n >= u.length) return new $Bytes(u, s, n, null);
  const to = new Uint8Array(n);
  copy(to, 0, u, s, n);
  return new $Bytes(to, 0, n, null);
};

/** The bytes of every value of the array `parts`, one after another. */
export const $concatBytes = (parts) => {
  let n = 0;
  for (const part of parts) n += part.n;
  if (n === 0) return $emptyBytes;
  const to = new Uint8Array(n);
  let at = 0;
  for (const part of parts) {
    copy(to, at, part.u, part.s, part.n);
    at += part.n;
  }
  return new $Bytes(to, 0, n, null);
};
