// The kernels of std/bigint.cheby over `BigInt` (D-2103, D-2104).
//
// An operand is an `Int` and a `Bytes`, which is empty when the `Int` is the
// value. A result is `Ok` of an `Int` within ±(2^53 - 1) or `Err` of the
// bytes of a value outside: a sign byte, then little-endian limbs of 64 bits
// (D-2111).

import { $bytes, $bytesEqual } from "../runtime-js/bytes.mjs";
import { $listOwning } from "../runtime-js/list.mjs";
import { $intOfBig } from "../runtime-js/num.mjs";
import { $ErrNil, $err, $ok, $order } from "../runtime-js/rt.mjs";
import { $hex2 } from "../runtime-js/string.mjs";

const MAX = 9007199254740991n;

// Bytes

const hexValue = (unit) => (unit < 58 ? unit - 48 : unit - 87);

const encode = (v) => {
  const negative = v < 0n;
  const hex = (negative ? -v : v).toString(16);
  const u = new Uint8Array(1 + 8 * Math.ceil(hex.length / 16));
  if (negative) u[0] = 1;
  for (let i = hex.length, at = 1; i > 0; i -= 2, at++) {
    const high = i > 1 ? hexValue(hex.charCodeAt(i - 2)) : 0;
    u[at] = (high << 4) | hexValue(hex.charCodeAt(i - 1));
  }
  return u;
};

const decode = (data) => {
  const { u, s, n } = data;
  let hex = "0x";
  for (let i = s + n - 1; i > s; i--) hex += $hex2(u[i]);
  const v = BigInt(hex);
  return u[s] === 1 ? -v : v;
};

/**
 * The bytes of a `BigInt`, which are written out only when something reads
 * them. It has the fields and the methods of a `$Bytes`. The result of one
 * kernel is mostly the operand of another, which takes `v`.
 */
class BigBytes {
  constructor(v) {
    this.v = v;
    this.written = null;
  }
  get u() {
    return this.written === null ? (this.written = encode(this.v)) : this.written;
  }
  get s() {
    return 0;
  }
  get n() {
    return this.u.length;
  }
  get room() {
    return null;
  }
  $equal(other) {
    if (other instanceof BigBytes) return this.v === other.v ? 0 : 1;
    return $bytesEqual(this, other) ? 0 : 1;
  }
  $hash(h) {
    $bytes(this.u).$hash(h);
  }
  $debug(p) {
    $bytes(this.u).$debug(p);
  }
}

/** The value of an operand. */
const value = (n, data) => {
  if (data instanceof BigBytes) return data.v;
  return data.n === 0 ? BigInt(n) : decode(data);
};

/** `v` as a kernel returns it. */
const result = (v) => (v <= MAX && v >= -MAX ? $ok(Number(v)) : $err(new BigBytes(v)));

// Conversions

export const from_int = (n) => $ok(n);
export const from_i8 = (n) => n;
export const from_i16 = (n) => n;
export const from_i32 = (n) => n;
export const from_i64 = (n) => result(n);
export const from_u8 = (n) => n;
export const from_u16 = (n) => n;
export const from_u32 = (n) => n;
export const from_u64 = (n) => result(n);

export const to_int = (n, data, location) => {
  const v = value(n, data);
  return BigInt.asIntN(64, v) === v ? $ok($intOfBig(v, location)) : $ErrNil;
};
export const to_i64 = (n, data) => {
  const v = value(n, data);
  return BigInt.asIntN(64, v) === v ? $ok(v) : $ErrNil;
};
export const to_u64 = (n, data) => {
  const v = value(n, data);
  return BigInt.asUintN(64, v) === v ? $ok(v) : $ErrNil;
};
/** `Number` rounds a `BigInt` to the nearest, ties to even. */
export const to_float = (n, data) => Number(value(n, data));

// Text

const PREFIXES = { 2: "0b", 8: "0o", 10: "", 16: "0x" };

/** How many digits of any base a number holds exactly. */
const EXACT_DIGITS = 10;

/** The value of `digits`, which are digits of `base`. */
const read = (digits, base) => {
  if (digits.length <= EXACT_DIGITS) return BigInt(parseInt(digits, base));
  const prefix = PREFIXES[base];
  if (prefix !== undefined) return BigInt(prefix + digits);
  // Neighbours are joined until one value is left, so that most products
  // are small.
  let parts = [];
  for (let end = digits.length; end > 0; end -= EXACT_DIGITS) {
    parts.push(BigInt(parseInt(digits.slice(Math.max(end - EXACT_DIGITS, 0), end), base)));
  }
  let scale = BigInt(base) ** BigInt(EXACT_DIGITS);
  while (parts.length > 1) {
    const joined = [];
    for (let i = 0; i < parts.length; i += 2) {
      joined.push(i + 1 < parts.length ? parts[i] + parts[i + 1] * scale : parts[i]);
    }
    parts = joined;
    if (parts.length > 1) scale *= scale;
  }
  return parts[0];
};

/** The value of the unit `c` as a digit, or 36. */
const digitValue = (c) => {
  if (c >= 48 && c <= 57) return c - 48;
  const lower = c | 32;
  return lower >= 97 && lower <= 122 ? lower - 87 : 36;
};

export const parse_base = (text, base) => {
  if (base < 2 || base > 36) return $ErrNil;
  const negative = text.startsWith("-");
  const digits = negative ? text.slice(1) : text;
  if (digits === "") return $ErrNil;
  for (let i = 0; i < digits.length; i++) {
    if (digitValue(digits.charCodeAt(i)) >= base) return $ErrNil;
  }
  const v = read(digits, base);
  return $ok(result(negative ? -v : v));
};

export const show = (n, data) => value(n, data).toString();

export const to_base = (n, data, base) =>
  base < 2 || base > 36 ? $ErrNil : $ok(value(n, data).toString(base));

/** Runs of digits, negative after a `-` that does not follow a digit (D-1605). */
export const find_all = (text) => {
  const found = [];
  for (const [digits] of text.matchAll(/(?<![0-9])-[0-9]+|[0-9]+/g)) {
    found.push(result(digits.length <= 15 ? BigInt(Number(digits)) : BigInt(digits)));
  }
  return $listOwning(found);
};

export const to_digits = (n, data) => {
  const digits = [];
  const text = value(n, data).toString();
  for (let i = text.startsWith("-") ? 1 : 0; i < text.length; i++) {
    digits.push(text.charCodeAt(i) - 48);
  }
  return $listOwning(digits);
};

// Arithmetic

export const compare = (a, aData, b, bData) => {
  const x = value(a, aData);
  const y = value(b, bData);
  return $order(x < y ? -1 : x > y ? 1 : 0);
};

export const add = (a, aData, b, bData) => result(value(a, aData) + value(b, bData));
export const sub = (a, aData, b, bData) => result(value(a, aData) - value(b, bData));
export const mul = (a, aData, b, bData) => result(value(a, aData) * value(b, bData));

/**
 * `mode` 0 is `div`, 1 `rem`, 2 `floor_div` and 3 `modulo`. Std never passes
 * a zero divisor. The result is 0 then.
 */
export const divide = (a, aData, b, bData, mode) => {
  const x = value(a, aData);
  const y = value(b, bData);
  if (y === 0n) return $ok(0);
  if (mode === 0) return result(x / y);
  const r = x % y;
  // The host rounds toward zero, the last two modes round down.
  const down = r !== 0n && r < 0n !== y < 0n;
  if (mode === 2) return result(down ? x / y - 1n : x / y);
  return result(mode === 3 && down ? r + y : r);
};

export const negate = (data) => new BigBytes(-value(0, data));
export const abs = (data) => {
  const v = value(0, data);
  return v < 0n ? new BigBytes(-v) : data;
};

/** `n` to the power `exponent`, and 1 for a negative `exponent` (D-298). */
export const pow = (n, data, exponent) => {
  const v = value(n, data);
  if (exponent <= 0) return $ok(1);
  // Not every host sees that these take no work.
  if (v === 0n || v === 1n) return $ok(Number(v));
  if (v === -1n) return $ok(exponent % 2 === 0 ? 1 : -1);
  return result(v ** BigInt(exponent));
};

/** The greatest common divisor, never negative (D-1606). */
export const gcd = (a, aData, b, bData) => {
  let x = value(a, aData);
  let y = value(b, bData);
  if (x < 0n) x = -x;
  if (y < 0n) y = -y;
  while (y > MAX) [x, y] = [y, x % y];
  if (y === 0n) return result(x);
  // The rest fits numbers, which are faster.
  let p = Number(y);
  let q = Number(x % y);
  while (q !== 0) [p, q] = [q, p % q];
  return $ok(p);
};
