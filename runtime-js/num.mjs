// Numbers: the text and the parsing of every numeric type, the arithmetic that
// generated code does not have in line, and what the kernels of std's numeric
// modules share.
//
// An `Int` is a number within ±(2^53 - 1) and never -0 (js-backend.md §3).
// Where native has a result outside that range, JS panics with "integer
// overflow" (D-037, D-357). The emitter gives the kernels that can do so the
// place of their call as a last argument, `location`, since native has no
// such panic. Every other panic of a kernel has no known location (D-732).

import { $ErrNil, $ok, $panic } from "./rt.mjs";

const MAX = Number.MAX_SAFE_INTEGER;
const TWO_32 = 4294967296;
const TWO_63 = 9223372036854775808;

const OVERFLOW = 2;
const SHIFT_RANGE = 8;

/** The location of a panic that a kernel raises (D-732). */
export const $unknown = "<unknown location>";

const overflow = (location = $unknown) => $panic(OVERFLOW, undefined, location);

/** The `Int` of the whole number `t`, which a 64-bit `Int` holds. */
export const $int = (t, location) => (t > MAX || t < -MAX ? overflow(location) : t);

/** `$int` of a `BigInt`. */
export const $intOfBig = (n, location) => (n > MAX || n < -MAX ? overflow(location) : Number(n));

// Bitwise operators on Int (§5.4.6)
//
// An `Int` is `high * 2^32 + low` with `high` from -2^21 to 2^21 - 1 and
// `low` from 0 to 2^32 - 1, the two halves of its 64-bit two's complement.
// The only result out of range is -2^53.

const join = (high, low, location) => $int(high * TWO_32 + (low >>> 0), location);

/** `a & b` on `Int`s. */
export const $and = (a, b, location) => {
  const low = a & b;
  if ((a | 0) === a && (b | 0) === b) return low;
  return join(Math.floor(a / TWO_32) & Math.floor(b / TWO_32), low, location);
};

/** `a | b` on `Int`s. */
export const $or = (a, b, location) => {
  const low = a | b;
  if ((a | 0) === a && (b | 0) === b) return low;
  return join(Math.floor(a / TWO_32) | Math.floor(b / TWO_32), low, location);
};

/** `a ^ b` on `Int`s. */
export const $xor = (a, b, location) => {
  const low = a ^ b;
  if ((a | 0) === a && (b | 0) === b) return low;
  return join(Math.floor(a / TWO_32) ^ Math.floor(b / TWO_32), low, location);
};

/** `a << b` on `Int`s. */
export const $shl = (a, b, location) => {
  if (b < 0 || b > 63) $panic(SHIFT_RANGE, undefined, location);
  return $int(a * 2 ** b, location);
};

/** `a >> b` on `Int`s. */
export const $shr = (a, b, location) => {
  if (b < 0 || b > 63) $panic(SHIFT_RANGE, undefined, location);
  return b < 32 && (a | 0) === a ? a >> b : Math.floor(a / 2 ** b);
};

// Shifts of the sized integers

/** `a << b` on integers of `bits` bits, at most 32. */
export const $shlS = (a, b, bits, signed, location) => {
  if (b < 0 || b >= bits) $panic(SHIFT_RANGE, undefined, location);
  const t = a * 2 ** b;
  return $wrapS(t, bits, signed) === t ? t : overflow(location);
};

/** `a >> b` on integers of `bits` bits, at most 32. */
export const $shrS = (a, b, bits, signed, location) => {
  if (b < 0 || b >= bits) $panic(SHIFT_RANGE, undefined, location);
  return signed ? a >> b : a >>> b;
};

const shiftAmount = (b, location) => {
  if (b < 0n || b > 63n) $panic(SHIFT_RANGE, undefined, location);
};

/** `a << b` on `I64`s. */
export const $shlI64 = (a, b, location) => {
  shiftAmount(b, location);
  const t = a << b;
  return BigInt.asIntN(64, t) === t ? t : overflow(location);
};

/** `a >> b` on `I64`s. */
export const $shrI64 = (a, b, location) => {
  shiftAmount(b, location);
  return a >> b;
};

/** `a << b` on `U64`s. */
export const $shlU64 = (a, b, location) => {
  shiftAmount(b, location);
  const t = a << b;
  return BigInt.asUintN(64, t) === t ? t : overflow(location);
};

/** `a >> b` on `U64`s. */
export const $shrU64 = $shrI64;

// Wrapping arithmetic

/** `a + b` of `Int`s modulo 2^64, whose sum 64 bits always hold. */
export const $wrapAdd = (a, b, location) => $int(a + b, location);

/** `a - b` of `Int`s modulo 2^64. */
export const $wrapSub = (a, b, location) => $int(a - b, location);

/** `a * b` of `Int`s modulo 2^64. */
export const $wrapMul = (a, b, location) => {
  const t = a * b;
  // A product that rounds to a number in range is exact.
  if (t <= MAX && t >= -MAX) return t + 0;
  return $intOfBig(BigInt.asIntN(64, BigInt(a) * BigInt(b)), location);
};

/**
 * The integer of `bits` bits, at most 32, with the low bits of `t`: the sum
 * or the difference of two such integers, wrapped.
 */
export const $wrapS = (t, bits, signed) => {
  const rest = 32 - bits;
  return signed ? (t << rest) >> rest : (t << rest) >>> rest;
};

/** The product of two integers of `bits` bits, at most 32, wrapped. */
export const $wrapMul32 = (a, b, bits, signed) => $wrapS(Math.imul(a, b), bits, signed);

// The order of floats (D-135): NaN is equal to NaN and above everything else,
// and -0.0 is equal to 0.0

/** A number below, at or above zero, as `a` is below, at or above `b`. */
export const $fcmp = (a, b) => {
  if (a < b) return -1;
  if (a > b) return 1;
  if (a === b) return 0;
  if (a === a) return -1;
  return b === b ? 1 : 0;
};

/** `a == b` on floats. */
export const $feq = (a, b) => a === b || (a !== a && b !== b);

// Results that fit a type or are Err(Nil)

/** `Ok(n)` when the number `n` is in `low..=high`. */
export const $fit = (n, low, high) => (n < low || n > high ? $ErrNil : $ok(n));

/** `Ok` of a `BigInt` as a number when it is in `low..=high`. */
export const $fitBig = (n, low, high) => (n < low || n > high ? $ErrNil : $ok(Number(n)));

/** `Ok(n)` of a `BigInt` that is an `I64`. */
export const $fitI64 = (n) => (BigInt.asIntN(64, n) === n ? $ok(n) : $ErrNil);

/** `Ok(n)` of a `BigInt` that is a `U64`. */
export const $fitU64 = (n) => (BigInt.asUintN(64, n) === n ? $ok(n) : $ErrNil);

/** `Ok` of a `BigInt` as an `Int`, whose range has 64 bits (D-357). */
export const $fitInt = (n, location) =>
  BigInt.asIntN(64, n) === n ? $ok($intOfBig(n, location)) : $ErrNil;

/**
 * `Ok` of the product of two `Int`s, or `Err(Nil)` when 64 bits do not
 * hold it.
 */
export const $fitProduct = (a, b, location) => {
  const t = a * b;
  if (t <= MAX && t >= -MAX) return $ok(t + 0);
  return $fitInt(BigInt(a) * BigInt(b), location);
};

/** `Ok` of the whole number `x` as an `Int` (D-132, D-357). */
export const $fitWhole = (x, location) =>
  x >= -TWO_63 && x < TWO_63 ? $ok($int(x + 0, location)) : $ErrNil;

// Integers as text (D-312, D-390)

/** The value of the digit of the code unit `c`, or 36 when it is none. */
const digitOf = (c) => {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 122) return c - 87;
  return c >= 65 && c <= 90 ? c - 55 : 36;
};

/** More than any integer type but `BigInt` holds. */
const TOO_LARGE = 1n << 64n;

/**
 * The integer that `text` writes as an optional `-` and digits of `base`:
 * a number within ±(2^53 - 1), a `BigInt` beyond, and `undefined` for any
 * other text, another base than 2 to 36, or an integer that 64 bits do not
 * hold.
 */
export const $readInt = (text, base) => {
  if (!(base >= 2 && base <= 36)) return undefined;
  const negative = text.charCodeAt(0) === 45;
  const { length } = text;
  let i = negative ? 1 : 0;
  if (i === length) return undefined;
  let n = 0;
  for (; i < length; i++) {
    const digit = digitOf(text.charCodeAt(i));
    if (digit >= base) return undefined;
    const next = n * base + digit;
    if (next > MAX) return readLong(text, i, n, base, negative);
    n = next;
  }
  // `-0` is 0 (D-558).
  return negative ? 0 - n : n;
};

/** Goes on with `$readInt` at `i`, where `n` gets too large for a number. */
const readLong = (text, i, n, base, negative) => {
  let long = BigInt(n);
  const wide = BigInt(base);
  for (; i < text.length; i++) {
    const digit = digitOf(text.charCodeAt(i));
    if (digit >= base) return undefined;
    long = long * wide + BigInt(digit);
    if (long >= TOO_LARGE) return undefined;
  }
  return negative ? -long : long;
};

/** `parse_base` of a type of at most 32 bits whose range is `low..=high`. */
export const $parseS = (text, base, low, high) => {
  const n = $readInt(text, base);
  return typeof n === "number" ? $fit(n, low, high) : $ErrNil;
};

/** `int::parse_base`. */
export const $parseInt = (text, base, location) => {
  const n = $readInt(text, base);
  if (typeof n === "number") return $ok(n);
  return n === undefined ? $ErrNil : $fitInt(n, location);
};

/** `i64::parse_base`. */
export const $parseI64 = (text, base) => {
  const n = $readInt(text, base);
  return n === undefined ? $ErrNil : $fitI64(BigInt(n));
};

/** `u64::parse_base`. */
export const $parseU64 = (text, base) => {
  const n = $readInt(text, base);
  return n === undefined ? $ErrNil : $fitU64(BigInt(n));
};

// Floats as text (§3.3.6, D-219, D-395)

/** `show` of a `Float`. */
export const $textFloat = (x) => {
  // JS writes the same shortest digits, and an exponent from the same size on.
  const text = String(x);
  if (Number.isInteger(x)) {
    if (x < 1e21 && x > -1e21) return x === 0 && 1 / x < 0 ? "-0.0" : text + ".0";
  } else if (x !== x) {
    return "NaN";
  } else if (x === Infinity) {
    return "inf";
  } else if (x === -Infinity) {
    return "-inf";
  } else if (x >= 1e-6 || x <= -1e-6) {
    return text;
  }
  const [digits, exponent] = text.split("e");
  const point = digits.includes(".") ? "" : ".0";
  return `${digits}${point}e${exponent.startsWith("+") ? exponent.slice(1) : exponent}`;
};

const singles = new Float32Array(1);
const singleBits = new Int32Array(singles.buffer);

/** 10^k, k from 0 to 12: 5^12 has 28 bits, so 25 bits times each is exact. */
const TENS = [1, 10, 100, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12];

/** `show` of an `F32`, with the digits that tell it from other `F32`s. */
export const $textF32 = (x) => {
  const v = Math.abs(x);
  // Up to 2^24 an integer is its own shortest text, or has the same digits.
  if (!(v < 3.5e38) || (Number.isInteger(v) && v <= 16777216)) return $textFloat(x);
  singles[0] = v;
  const bits = singleBits[0];
  singleBits[0] = bits - 1;
  const below = singles[0];
  // Every decimal between the midpoints to the neighbours reads back as
  // `v`, and the midpoints themselves do when its last bit is 0. The number
  // after the largest one counts as 2^128.
  const low = (below + v) / 2;
  singleBits[0] = bits + 1;
  const high = ((bits === 0x7f7fffff ? 2 ** 128 : singles[0]) + v) / 2;
  const even = (bits & 1) === 0;
  // Above 2^24 the shortest text can end in zeros that `v` does not have.
  const short = v >= 1e-3 && v < 16777216 ? shortDecimal(v, low, high, even) : undefined;
  const decimal = short === undefined ? longDecimal(v, low, high, even) : short;
  return $textFloat(x < 0 ? -decimal : decimal);
};

/**
 * The decimal with the fewest digits between `low` and `high`, the one
 * closest to `v`, and of two as close the one whose last digit is even. As a
 * number, whose shortest text it is. Every product here is exact.
 */
const shortDecimal = (v, low, high, even) => {
  for (const ten of TENS) {
    const scaled = v * ten;
    let n = Math.floor(scaled + 0.5);
    if (n - scaled === 0.5 && n % 2 === 1) n--;
    const first = low * ten;
    const last = high * ten;
    if (even ? n >= first && n <= last : n > first && n < last) return n / ten;
  }
  return undefined;
};

/** `shortDecimal` for every size. */
const longDecimal = (v, low, high, even) => {
  const fits = (n) => (even ? n >= low && n <= high : n > low && n < high);
  for (let digits = 0; digits < 8; digits++) {
    const text = v.toExponential(digits);
    const n = Number(text);
    if (fits(n)) {
      // Of two decimals as close `toExponential` gives the upper one, whose
      // last digit can be odd. They are as close when the digits that it
      // left out are a 5 and zeros.
      if (n > v && /[13579]e/.test(text) && /^50*e/.test(v.toExponential(40).slice(digits + 2))) {
        const [m, e] = text.split("e");
        const down = Number(`${BigInt(m.replace(".", "")) - 1n}e${Number(e) - digits}`);
        if (fits(down)) return down;
      }
      return n;
    }
    // Below a power of two the neighbour is nearer than above it, so the
    // next decimal up may fit where the closest, below `v`, does not.
    if (n < v) {
      const [m, e] = text.split("e");
      const up = Number(`${BigInt(m.replace(".", "")) + 1n}e${Number(e) - digits}`);
      if (fits(up)) return up;
    }
  }
  return Number(v.toExponential(8));
};

/** `float::to_fixed` (D-1085). */
export const $toFixed = (x, digits) => {
  if (!Number.isFinite(x)) return $textFloat(x);
  const places = digits < 0 ? 0 : digits > 100 ? 100 : digits;
  const size = Math.abs(x);
  const sign = x < 0 || Object.is(x, -0) ? "-" : "";
  // Below 10^21 the host rounds the exact value, ties away from zero.
  if (size < 1e21) return sign + size.toFixed(places);
  return sign + BigInt(size) + (places > 0 ? "." + "0".repeat(places) : "");
};

// Floats from text (D-313, D-394)

const FLOAT = /^-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;

/** The number that `text` writes, or `undefined`. */
const readFloat = (text) => {
  if (FLOAT.test(text)) return Number(text);
  if (text === "NaN") return NaN;
  if (text === "inf") return Infinity;
  return text === "-inf" ? -Infinity : undefined;
};

/** The result of `float::parse` as a number, or `undefined`. */
export const $readFloat = readFloat;

/** The result of `f32::parse` as a number, or `undefined`. */
export const $readF32 = (text) => {
  const x = readFloat(text);
  if (x === undefined || !isMidpoint(x)) return x === undefined ? x : Math.fround(x);
  return Math.fround(away(x, compareDecimal(text, x)));
};

/**
 * Whether `x` lies halfway between two `F32`s. Only then may rounding a
 * decimal to a `Float` first change which `F32` it rounds to.
 */
const isMidpoint = (x) => {
  const size = Math.abs(x);
  if (!(size < 3.5e38) || size < 2 ** -150) return false;
  // The distance between the `F32`s around `size`.
  let unit = 2 ** -149;
  if (size >= 2 ** -126) unit = 2 ** (Math.floor(Math.log2(size)) - 23);
  // The logarithm may be off by one next to a power of two, which is no
  // midpoint for either unit.
  return (size / unit) % 1 === 0.5;
};

/** `x` moved a little up when `order` is above 0, and down below 0. */
const away = (x, order) => x + (order * Math.abs(x)) / 2 ** 50;

/** The sign of the decimal `text` minus `x`, both exact. */
const compareDecimal = (text, x) => {
  const [digits, exponent = "0"] = text.toLowerCase().split("e");
  const [whole, fraction = ""] = digits.split(".");
  const power = Number(exponent) - fraction.length;
  let decimal = BigInt(whole + fraction);
  if (text.startsWith("-") && decimal > 0n && !whole.startsWith("-")) decimal = -decimal;
  // x = scaled / 2^200: a midpoint of `F32`s has no bit below 2^-150.
  let exact = BigInt(x * 2 ** 200);
  decimal <<= 200n;
  if (power >= 0) decimal *= 10n ** BigInt(power);
  else exact *= 10n ** BigInt(-power);
  return decimal < exact ? -1 : decimal > exact ? 1 : 0;
};

/** The `F32` nearest to the integer `n`, a `BigInt`. */
export const $f32OfBig = (n) => {
  const x = Number(n);
  if (!isMidpoint(x)) return Math.fround(x);
  const exact = BigInt(x);
  return Math.fround(away(x, n < exact ? -1 : n > exact ? 1 : 0));
};

/** `x` rounded to a whole number, halves away from zero (D-314). */
export const $round = (x) => {
  const t = Math.trunc(x);
  const rest = x - t;
  return rest >= 0.5 ? t + 1 : rest <= -0.5 ? t - 1 : t;
};
