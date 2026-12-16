import {
  bytesData,
  bytesNew,
  err,
  f32Get,
  f32New,
  floatGet,
  floatNew,
  listGet,
  listLength,
  listNew,
  none,
  ok,
  optionGet,
  resultIsOk,
  some,
} from "cheby:ffi";

export const half = (n) => (n % 2 === 0 ? some(n / 2) : none());
export const orZero = (n) => optionGet(n) ?? 0;
export const parse = (text) => {
  const x = Number(text);
  return Number.isNaN(x) ? err("not a number") : ok(floatNew(x));
};
export const isOk = (result) => resultIsOk(result);

const map = (list, f) => {
  const out = [];
  for (let i = 0; i < listLength(list); i++) out.push(f(listGet(list, i)));
  return listNew(out);
};
export const doubled = (list) => map(list, (n) => n * 2);
export const halves = (list) => map(list, (x) => floatNew(floatGet(x) / 2));
export const halves32 = (list) => map(list, (x) => f32New(f32Get(x) / 2));
export const reversed = (bytes) => bytesNew(Uint8Array.from(bytesData(bytes)).reverse());
