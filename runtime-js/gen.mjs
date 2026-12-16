// What only generated code uses: the function values that may wait, and the
// nominal descriptors of the built-in types (js-backend.md §3, §5).

import { $Nominal } from "./rt.mjs";

/**
 * Makes the generator function `g` a function value. A caller asks `f.g`
 * whether a function value may wait, so `g` holds itself: one object, where a
 * function with a generator beside it would be two.
 */
export const $g = (g) => {
  g.g = g;
  return g;
};

export const $dInt = new $Nominal("Int", "");
export const $dFloat = new $Nominal("Float", "");
export const $dF32 = new $Nominal("F32", "");
export const $dI8 = new $Nominal("I8", "");
export const $dI16 = new $Nominal("I16", "");
export const $dI32 = new $Nominal("I32", "");
export const $dI64 = new $Nominal("I64", "");
export const $dU8 = new $Nominal("U8", "");
export const $dU16 = new $Nominal("U16", "");
export const $dU32 = new $Nominal("U32", "");
export const $dU64 = new $Nominal("U64", "");
export const $dBool = new $Nominal("Bool", "");
export const $dNil = new $Nominal("Nil", "");
export const $dString = new $Nominal("String", "");
export const $dBytes = new $Nominal("Bytes", "");
export const $dList = new $Nominal("List", "");
export const $dMap = new $Nominal("Map", "");
export const $dSet = new $Nominal("Set", "");
export const $dOption = new $Nominal("Option", "");
export const $dResult = new $Nominal("Result", "");
export const $dOrder = new $Nominal("Order", "");
export const $dTuple = new $Nominal("Tuple", "");
export const $dFn = new $Nominal("Fn", "");
export const $dShow = new $Nominal("dyn Show", "");
