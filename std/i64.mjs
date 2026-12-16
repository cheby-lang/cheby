// The kernels of std::i64 (D-308, D-309, D-312). An `I64` is a `BigInt`.

import { $fitI64, $parseI64 } from "../runtime-js/num.mjs";

export const from_int = (n) => BigInt(n);
export const from_i8 = (n) => BigInt(n);
export const from_i16 = (n) => BigInt(n);
export const from_i32 = (n) => BigInt(n);
export const from_u8 = (n) => BigInt(n);
export const from_u16 = (n) => BigInt(n);
export const from_u32 = (n) => BigInt(n);
export const from_u64 = (n) => $fitI64(n);

export const parse = (text) => $parseI64(text, 10);
export const parse_base = (text, base) => $parseI64(text, base);
export const show = (n) => String(n);

export const checked_add = (a, b) => $fitI64(a + b);
export const checked_sub = (a, b) => $fitI64(a - b);
export const checked_mul = (a, b) => $fitI64(a * b);

export const wrapping_add = (a, b) => BigInt.asIntN(64, a + b);
export const wrapping_sub = (a, b) => BigInt.asIntN(64, a - b);
export const wrapping_mul = (a, b) => BigInt.asIntN(64, a * b);
export const wrapping_neg = (n) => BigInt.asIntN(64, -n);
