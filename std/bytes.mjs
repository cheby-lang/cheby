// The kernels of std/bytes.cheby. A `Bytes` is a part of an array, and an
// append writes behind it when it can: runtime-js/bytes.mjs.

import {
  $append,
  $bytes,
  $concatBytes,
  $emptyBytes,
  $end,
  $grown,
  $part,
} from "../runtime-js/bytes.mjs";
import { $listArray, $listOwning } from "../runtime-js/list.mjs";
import { $None, $some } from "../runtime-js/rt.mjs";
import { $encode } from "../runtime-js/string.mjs";

const make = () => $emptyBytes;
export { make as new };

export const from_list = (values) => $bytes(Uint8Array.from($listArray(values)));
export const from_string = (text) => $bytes($encode(text));

// Reading

export const length = (data) => data.n;

export const get = (data, index) =>
  index >= 0 && index < data.n ? $some(data.u[data.s + index]) : $None;

/** Whether the bytes of `data` from `start` to `end` are `other`. */
export const equals_range = (data, start, end, other) => {
  const { u, s, n } = data;
  const { u: v, s: t, n: k } = other;
  if (start < 0 || end > n || end - start !== k) return false;
  for (let i = 0; i < k; i++) {
    if (u[s + start + i] !== v[t + i]) return false;
  }
  return true;
};

/** The first byte from `from` on that JSON text escapes, or the end. */
export const json_plain_end = (data, from) => {
  const { u, s, n } = data;
  const end = s + n;
  for (let i = s + (from < 0 ? 0 : from); i < end; i++) {
    const c = u[i];
    if (c < 32 || c === 34 || c === 92) return i - s;
  }
  return n;
};

/**
 * The search of Knuth, Morris and Pratt, so that no pair of inputs takes more
 * than linear time.
 */
export const index_of = (data, part, from) => {
  const { u, s, n } = data;
  const { u: v, s: t, n: k } = part;
  const start = from < 0 ? 0 : from > n ? n : from;
  if (k === 0) return $some(start);
  if (k > n - start) return $None;
  if (k === 1) {
    const at = u.indexOf(v[t], s + start);
    return at >= 0 && at < s + n ? $some(at - s) : $None;
  }
  // For each length of a match, that of the longest shorter one in it.
  const shorter = new Int32Array(k + 1);
  for (let i = 1, matched = 0; i < k; i++) {
    while (matched > 0 && v[t + i] !== v[t + matched]) matched = shorter[matched];
    if (v[t + i] === v[t + matched]) matched++;
    shorter[i + 1] = matched;
  }
  const end = s + n;
  for (let i = s + start, matched = 0; i < end; i++) {
    const c = u[i];
    while (matched > 0 && c !== v[t + matched]) matched = shorter[matched];
    if (c === v[t + matched] && ++matched === k) return $some(i - s - k + 1);
  }
  return $None;
};

export const slice = (data, start, end) =>
  $part(data, start < 0 ? 0 : start, end > data.n ? data.n : end);

export const to_list = (data) => {
  const { u, s, n } = data;
  const values = new Array(n);
  for (let i = 0; i < n; i++) values[i] = u[s + i];
  return $listOwning(values);
};

// Building

export const append = (a, b) => $append(a, b);
export const concat = (parts) => $concatBytes($listArray(parts));

export const push = (data, byte) => {
  const r = $grown(data, 1);
  r.u[$end(r) - 1] = byte;
  return r;
};
export const push_i8 = (data, value) => push(data, value);

// Integers of several bytes (D-334). An array takes a number modulo 256.

const push2 = (data, a, b) => {
  const r = $grown(data, 2);
  const i = $end(r) - 2;
  r.u[i] = a;
  r.u[i + 1] = b;
  return r;
};

const push4 = (data, a, b, c, d) => {
  const r = $grown(data, 4);
  const i = $end(r) - 4;
  const { u } = r;
  u[i] = a;
  u[i + 1] = b;
  u[i + 2] = c;
  u[i + 3] = d;
  return r;
};

// Where a 64-bit integer becomes bytes and bytes become one.
const scratch = new DataView(new ArrayBuffer(8));

const push8 = (data, value, little) => {
  const r = $grown(data, 8);
  const at = $end(r) - 8;
  scratch.setBigUint64(0, value, little);
  for (let i = 0; i < 8; i++) r.u[at + i] = scratch.getUint8(i);
  return r;
};

export const push_u16_be = (data, value) => push2(data, value >> 8, value);
export const push_u16_le = (data, value) => push2(data, value, value >> 8);
export const push_i16_be = push_u16_be;
export const push_i16_le = push_u16_le;
export const push_u32_be = (data, value) => push4(data, value >> 24, value >> 16, value >> 8, value);
export const push_u32_le = (data, value) => push4(data, value, value >> 8, value >> 16, value >> 24);
export const push_i32_be = push_u32_be;
export const push_i32_le = push_u32_le;
export const push_u64_be = (data, value) => push8(data, value, false);
export const push_u64_le = (data, value) => push8(data, value, true);
export const push_i64_be = push_u64_be;
export const push_i64_le = push_u64_le;

/** Whether `data` holds `k` bytes from `offset` on. */
const holds = (data, offset, k) => offset >= 0 && offset <= data.n - k;

const read2 = (data, offset, high, low) => {
  const { u, s } = data;
  return (u[s + offset + high] << 8) | u[s + offset + low];
};

const read4 = (data, offset, little) => {
  const { u } = data;
  const i = data.s + offset;
  return little
    ? u[i] | (u[i + 1] << 8) | (u[i + 2] << 16) | (u[i + 3] << 24)
    : (u[i] << 24) | (u[i + 1] << 16) | (u[i + 2] << 8) | u[i + 3];
};

const load8 = (data, offset) => {
  const { u, s } = data;
  for (let i = 0; i < 8; i++) scratch.setUint8(i, u[s + offset + i]);
  return scratch;
};

export const read_i8 = (data, offset) =>
  holds(data, offset, 1) ? $some((data.u[data.s + offset] << 24) >> 24) : $None;

export const read_u16_be = (data, offset) =>
  holds(data, offset, 2) ? $some(read2(data, offset, 0, 1)) : $None;
export const read_u16_le = (data, offset) =>
  holds(data, offset, 2) ? $some(read2(data, offset, 1, 0)) : $None;
export const read_i16_be = (data, offset) =>
  holds(data, offset, 2) ? $some((read2(data, offset, 0, 1) << 16) >> 16) : $None;
export const read_i16_le = (data, offset) =>
  holds(data, offset, 2) ? $some((read2(data, offset, 1, 0) << 16) >> 16) : $None;

export const read_u32_be = (data, offset) =>
  holds(data, offset, 4) ? $some(read4(data, offset, false) >>> 0) : $None;
export const read_u32_le = (data, offset) =>
  holds(data, offset, 4) ? $some(read4(data, offset, true) >>> 0) : $None;
export const read_i32_be = (data, offset) =>
  holds(data, offset, 4) ? $some(read4(data, offset, false)) : $None;
export const read_i32_le = (data, offset) =>
  holds(data, offset, 4) ? $some(read4(data, offset, true)) : $None;

export const read_u64_be = (data, offset) =>
  holds(data, offset, 8) ? $some(load8(data, offset).getBigUint64(0, false)) : $None;
export const read_u64_le = (data, offset) =>
  holds(data, offset, 8) ? $some(load8(data, offset).getBigUint64(0, true)) : $None;
export const read_i64_be = (data, offset) =>
  holds(data, offset, 8) ? $some(load8(data, offset).getBigInt64(0, false)) : $None;
export const read_i64_le = (data, offset) =>
  holds(data, offset, 8) ? $some(load8(data, offset).getBigInt64(0, true)) : $None;
