// The kernels of std::f32. An `F32` is a number that `Math.fround` leaves as
// it is; inside an `Ok` it is a box (D-2264).

import { $f32OfBig, $fitWhole, $readF32, $round, $textF32 } from "../runtime-js/num.mjs";
import { $ErrNil, $F32, $ok } from "../runtime-js/rt.mjs";

export const from_float = (x) => Math.fround(x);
export const from_int = (n) => Math.fround(n);
export const from_i8 = (n) => n;
export const from_i16 = (n) => n;
export const from_i32 = (n) => Math.fround(n);
export const from_i64 = (n) => $f32OfBig(n);
export const from_u8 = (n) => n;
export const from_u16 = (n) => n;
export const from_u32 = (n) => Math.fround(n);
export const from_u64 = (n) => $f32OfBig(n);

export const parse = (text) => {
  const x = $readF32(text);
  return x === undefined ? $ErrNil : $ok(new $F32(x));
};
export const show = (x) => $textF32(x);

export const truncate = (x) => $fitWhole(Math.trunc(x));
export const round = (x) => $fitWhole($round(x));
export const floor = (x) => $fitWhole(Math.floor(x));
export const ceil = (x) => $fitWhole(Math.ceil(x));
