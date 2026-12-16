// The kernels of std::u64 (D-308, D-309, D-312). A `U64` is a `BigInt`.

import { $fitU64, $parseU64 } from "../runtime-js/num.mjs";
import { $ErrNil, $ok } from "../runtime-js/rt.mjs";

export const from_int = (n) => (n < 0 ? $ErrNil : $ok(BigInt(n)));
export const from_i8 = (n) => (n < 0 ? $ErrNil : $ok(BigInt(n)));
export const from_i16 = (n) => (n < 0 ? $ErrNil : $ok(BigInt(n)));
export const from_i32 = (n) => (n < 0 ? $ErrNil : $ok(BigInt(n)));
export const from_i64 = (n) => $fitU64(n);
export const from_u8 = (n) => BigInt(n);
export const from_u16 = (n) => BigInt(n);
export const from_u32 = (n) => BigInt(n);

export const parse = (text) => $parseU64(text, 10);
export const parse_base = (text, base) => $parseU64(text, base);
export const show = (n) => String(n);

export const checked_add = (a, b) => $fitU64(a + b);
export const checked_sub = (a, b) => $fitU64(a - b);
export const checked_mul = (a, b) => $fitU64(a * b);

export const wrapping_add = (a, b) => BigInt.asUintN(64, a + b);
export const wrapping_sub = (a, b) => BigInt.asUintN(64, a - b);
export const wrapping_mul = (a, b) => BigInt.asUintN(64, a * b);
export const wrapping_neg = (n) => BigInt.asUintN(64, -n);
