// The kernels of std::int. An `Int` is a number within ±(2^53 - 1), and a
// result that only native's 64 bits hold is a panic at `location`, the place
// of the call (D-037, D-357).

import {
  $fitInt,
  $fitProduct,
  $int,
  $parseInt,
  $wrapAdd,
  $wrapMul,
  $wrapSub,
} from "../runtime-js/num.mjs";
import { $ErrNil, $ok } from "../runtime-js/rt.mjs";

export const from_i8 = (n) => n;
export const from_i16 = (n) => n;
export const from_i32 = (n) => n;
export const from_i64 = (n, location) => $fitInt(n, location);
export const from_u8 = (n) => n;
export const from_u16 = (n) => n;
export const from_u32 = (n) => n;
export const from_u64 = (n, location) => $fitInt(n, location);

export const parse = (text, location) => $parseInt(text, 10, location);
export const parse_base = (text, base, location) => $parseInt(text, base, location);
export const show = (n) => String(n);
export const to_base = (n, base) => (base >= 2 && base <= 36 ? $ok(n.toString(base)) : $ErrNil);

// 64 bits hold every sum and every difference of two `Int`s here.
export const checked_add = (a, b, location) => $ok($int(a + b, location));
export const checked_sub = (a, b, location) => $ok($int(a - b, location));
export const checked_mul = (a, b, location) => $fitProduct(a, b, location);
export const checked_neg = (n) => $ok(0 - n);

/** `n` to the power `exponent`, and 1 for a negative `exponent` (D-298). */
export const checked_pow = (n, exponent, location) => {
  if (exponent <= 0) return $ok(1);
  // Beyond 64 only these three stay in range, and the last bit decides.
  if (exponent > 64 && n >= -1 && n <= 1) return $ok(exponent % 2 === 0 ? n * n : n);
  if (exponent > 64) return $ErrNil;
  const t = n ** exponent;
  // The host's power may be rounded, but not by so much.
  if (Math.abs(t) < 2 ** 52) return $ok(Math.round(t) + 0);
  return $fitInt(BigInt(n) ** BigInt(exponent), location);
};

export const wrapping_add = (a, b, location) => $wrapAdd(a, b, location);
export const wrapping_sub = (a, b, location) => $wrapSub(a, b, location);
export const wrapping_mul = (a, b, location) => $wrapMul(a, b, location);
export const wrapping_neg = (n) => 0 - n;
