// The kernels of std::i16 (D-308, D-309, D-312). An `I16` is a number.

import { $fit, $fitBig, $parseS } from "../runtime-js/num.mjs";

const LOW = -32768;
const HIGH = 32767;

export const from_int = (n) => $fit(n, LOW, HIGH);
export const from_i8 = (n) => n;
export const from_i32 = (n) => $fit(n, LOW, HIGH);
export const from_i64 = (n) => $fitBig(n, LOW, HIGH);
export const from_u8 = (n) => n;
export const from_u16 = (n) => $fit(n, LOW, HIGH);
export const from_u32 = (n) => $fit(n, LOW, HIGH);
export const from_u64 = (n) => $fitBig(n, LOW, HIGH);

export const parse = (text) => $parseS(text, 10, LOW, HIGH);
export const parse_base = (text, base) => $parseS(text, base, LOW, HIGH);
export const show = (n) => String(n);

export const checked_add = (a, b) => $fit(a + b, LOW, HIGH);
export const checked_sub = (a, b) => $fit(a - b, LOW, HIGH);
export const checked_mul = (a, b) => $fit(a * b + 0, LOW, HIGH);

export const wrapping_add = (a, b) => ((a + b) << 16) >> 16;
export const wrapping_sub = (a, b) => ((a - b) << 16) >> 16;
export const wrapping_mul = (a, b) => (Math.imul(a, b) << 16) >> 16;
export const wrapping_neg = (n) => (-n << 16) >> 16;
