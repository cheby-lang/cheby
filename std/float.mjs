// The kernels of std::float. A `Float` is a number, also as an argument and a
// result here; inside an `Ok` it is a box (D-2264).

import { $atan2, $cos, $exp, $ln, $pow, $sin, $tan } from "../runtime-js/math.mjs";
import { $fitWhole, $readFloat, $round, $textFloat, $toFixed } from "../runtime-js/num.mjs";
import { $ErrNil, $Float, $ok } from "../runtime-js/rt.mjs";

export const from_int = (n) => n;
export const from_i8 = (n) => n;
export const from_i16 = (n) => n;
export const from_i32 = (n) => n;
export const from_i64 = (n) => Number(n);
export const from_u8 = (n) => n;
export const from_u16 = (n) => n;
export const from_u32 = (n) => n;
export const from_u64 = (n) => Number(n);
export const from_f32 = (n) => n;

export const parse = (text) => {
  const x = $readFloat(text);
  return x === undefined ? $ErrNil : $ok(new $Float(x));
};
export const show = (x) => $textFloat(x);
export const to_fixed = (x, digits) => $toFixed(x, digits);

export const truncate = (x, location) => $fitWhole(Math.trunc(x), location);
export const round = (x, location) => $fitWhole($round(x), location);
export const floor = (x, location) => $fitWhole(Math.floor(x), location);
export const ceil = (x, location) => $fitWhole(Math.ceil(x), location);

// IEEE 754 rounds a square root correctly, so the host's is the one.
export const sqrt = (x) => Math.sqrt(x);
export const pow = (x, exponent) => $pow(x, exponent);
export const exp = (x) => $exp(x);
export const ln = (x) => $ln(x);
export const sin = (x) => $sin(x);
export const cos = (x) => $cos(x);
export const tan = (x) => $tan(x);
export const atan2 = (y, x) => $atan2(y, x);
