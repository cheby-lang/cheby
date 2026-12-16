// Operations on scalars with the kernels of the JS runtime, each from a line
// of text to a line of text. scalars.cheby does the same on native.

import * as bigint from "../../std/bigint.mjs";
import * as bytes from "../../std/bytes.mjs";
import * as digest from "../../std/digest.mjs";
import * as f32 from "../../std/f32.mjs";
import * as float from "../../std/float.mjs";
import * as i32 from "../../std/i32.mjs";
import * as i64 from "../../std/i64.mjs";
import * as i8 from "../../std/i8.mjs";
import * as int from "../../std/int.mjs";
import * as string from "../../std/string.mjs";
import * as u16 from "../../std/u16.mjs";
import * as u32 from "../../std/u32.mjs";
import * as u64 from "../../std/u64.mjs";
import * as u8 from "../../std/u8.mjs";
import { $emptyBytes } from "../bytes.mjs";
import { $debug, $equal } from "../generic.mjs";
import { $listOf, $listToArray } from "../list.mjs";
import * as num from "../num.mjs";
import { $ErrNil, $F32, $Float, $ok, $Panic, $T2, $T3, $T4, $T5 } from "../rt.mjs";

// Reading operands

const orElse = (result, value) => (result.t === 0 ? result.f0 : value);
const unboxed = (x) => (typeof x === "object" ? x.v : x);

const floatOf = (text) => unboxed(orElse(float.parse(text), 0));
const f32Of = (text) => unboxed(orElse(f32.parse(text), 0));
const intOf = (text) => orElse(int.parse(text), 0);
const i8Of = (text) => orElse(i8.parse(text), 0);
const u8Of = (text) => orElse(u8.parse(text), 0);
const i32Of = (text) => orElse(i32.parse(text), 0);
const u32Of = (text) => orElse(u32.parse(text), 0);
const i64Of = (text) => orElse(i64.parse(text), 0n);
const u64Of = (text) => orElse(u64.parse(text), 0n);

/** The two arguments that a kernel takes for a `BigInt`. */
const operand = (result) => (result.t === 0 ? [result.f0, $emptyBytes] : [0, result.f0]);
const bigOf = (text) => operand(orElse(bigint.parse_base(text, 10), $ok(0)));

const wordsOf = (codes) => $listToArray(string.words(codes));
const textOf = (codes) =>
  orElse(string.from_code_point_values($listOf(wordsOf(codes).map(intOf))), "?");
const bytesOf = (codes) => bytes.from_list($listOf(wordsOf(codes).map(u8Of)));

// Writing results

const TUPLES = { 2: $T2, 3: $T3, 4: $T4, 5: $T5 };
const tuple = (...parts) => $debug(new TUPLES[parts.length](...parts));
const list = (...items) => $debug($listOf(items));
const floats = (...items) => list(...items.map((x) => new $Float(x)));
const f32s = (...items) => list(...items.map((x) => new $F32(x)));
const bigText = (result) => bigint.show(...operand(result));

const AT = "here";
const { fround } = Math;

const shifts = (bits, signed, unsigned) => (a, b, c) => {
  const [x, y] = [signed(a), unsigned(b)];
  const n = signed(c);
  return [
    list(num.$shlS(x, n, bits, true, AT), num.$shrS(x, n, bits, true, AT)),
    list(num.$shlS(y, n, bits, false, AT), num.$shrS(y, n, bits, false, AT)),
  ].join(" ");
};

const operations = {
  float_show(a) {
    const x = floatOf(a);
    return `${$debug(new $Float(x))} ${float.show(x)}`;
  },
  f32_show(a) {
    const x = f32Of(a);
    return `${$debug(new $F32(x))} ${f32.show(x)}`;
  },
  float_parse: (a) => $debug(float.parse(textOf(a))),
  f32_parse: (a) => $debug(f32.parse(textOf(a))),
  to_fixed: (a, b) => float.to_fixed(floatOf(a), intOf(b)),
  float_round(a) {
    const x = floatOf(a);
    return tuple(float.truncate(x), float.round(x), float.floor(x), float.ceil(x));
  },
  f32_round(a) {
    const x = f32Of(a);
    return tuple(f32.truncate(x), f32.round(x), f32.floor(x), f32.ceil(x));
  },
  float_arithmetic(a, b) {
    const [x, y] = [floatOf(a), floatOf(b)];
    return floats(x + y, x - y, x * y, x / y, x % y, -x, float.sqrt(x));
  },
  f32_arithmetic(a, b) {
    const [x, y] = [f32Of(a), f32Of(b)];
    const results = [x + y, x - y, x * y, x / y, x % y, -x].map(fround);
    return f32s(...results, f32.from_float(floatOf(a)));
  },
  math(a) {
    const x = floatOf(a);
    return floats(float.exp(x), float.ln(x), float.sin(x), float.cos(x), float.tan(x));
  },
  pow_atan2(a, b) {
    const [x, y] = [floatOf(a), floatOf(b)];
    return floats(float.pow(x, y), float.atan2(x, y));
  },
  int_parse: (a, b) => $debug(int.parse_base(textOf(a), intOf(b))),
  sized_parse(a, b) {
    const text = textOf(a);
    const base = intOf(b);
    const to = (module) => module.parse_base(text, base);
    return [
      tuple(to(i8), to(u8), to(i32), to(u32)),
      tuple(to(i64), to(u64), to(u16), i8.parse(text)),
    ].join(" ");
  },
  int_base: (a, b) => $debug(int.to_base(intOf(a), intOf(b))),
  int_bits(a, b) {
    const [x, y] = [intOf(a), intOf(b)];
    return list(num.$and(x, y, AT), num.$or(x, y, AT), num.$xor(x, y, AT));
  },
  int_shl: (a, b) => int.show(num.$shl(intOf(a), intOf(b), AT)),
  int_shr: (a, b) => int.show(num.$shr(intOf(a), intOf(b), AT)),
  int_pow: (a, b) => $debug(int.checked_pow(intOf(a), intOf(b))),
  int_wrapping(a, b) {
    const [x, y] = [intOf(a), intOf(b)];
    return list(int.wrapping_add(x, y), int.wrapping_sub(x, y), int.wrapping_mul(x, y));
  },
  int_mul: (a, b) => $debug(int.checked_mul(intOf(a), intOf(b))),
  i8(a, b) {
    const [x, y] = [i8Of(a), i8Of(b)];
    const negated = x === -128 ? $ErrNil : $ok(0 - x);
    return [
      list(i8.wrapping_add(x, y), i8.wrapping_sub(x, y), i8.wrapping_mul(x, y), i8.wrapping_neg(x)),
      list(i8.checked_add(x, y), i8.checked_sub(x, y), i8.checked_mul(x, y), negated),
    ].join(" ");
  },
  i32(a, b) {
    const [x, y] = [i32Of(a), i32Of(b)];
    const wrapped = [i32.wrapping_add(x, y), i32.wrapping_sub(x, y), i32.wrapping_mul(x, y)];
    const checked = [i32.checked_add(x, y), i32.checked_sub(x, y), i32.checked_mul(x, y)];
    return `${list(...wrapped, x & y, x | y, x ^ y)} ${list(...checked)}`;
  },
  u32(a, b) {
    const [x, y] = [u32Of(a), u32Of(b)];
    const wrapped = [u32.wrapping_add(x, y), u32.wrapping_sub(x, y), u32.wrapping_mul(x, y)];
    const checked = [u32.checked_add(x, y), u32.checked_sub(x, y), u32.checked_mul(x, y)];
    return `${list(...wrapped, (x & y) >>> 0, (x | y) >>> 0, (x ^ y) >>> 0)} ${list(...checked)}`;
  },
  shift_32: shifts(32, i32Of, u32Of),
  shift_8: shifts(8, i8Of, u8Of),
  shift_64(a, b, c) {
    const [x, y] = [i64Of(a), u64Of(b)];
    const n = i64Of(c);
    return [
      list(num.$shlI64(x, n, AT), num.$shrI64(x, n, AT)),
      list(num.$shlU64(y, n, AT), num.$shrU64(y, n, AT)),
    ].join(" ");
  },
  i64(a, b) {
    const [x, y] = [i64Of(a), i64Of(b)];
    const wrapped = [i64.wrapping_add(x, y), i64.wrapping_sub(x, y), i64.wrapping_mul(x, y)];
    return [
      list(...wrapped, i64.wrapping_neg(x)),
      list(i64.checked_add(x, y), i64.checked_sub(x, y), i64.checked_mul(x, y)),
      tuple(
        i32.from_i64(x),
        u8.from_i64(x),
        u64.from_i64(x),
        new $Float(float.from_i64(x)),
        new $F32(f32.from_i64(x)),
      ),
    ].join(" ");
  },
  u64(a, b) {
    const [x, y] = [u64Of(a), u64Of(b)];
    return [
      list(u64.wrapping_add(x, y), u64.wrapping_sub(x, y), u64.wrapping_mul(x, y)),
      list(u64.checked_add(x, y), u64.checked_sub(x, y), u64.checked_mul(x, y)),
      tuple(
        i64.from_u64(x),
        u32.from_u64(x),
        new $Float(float.from_u64(x)),
        new $F32(f32.from_u64(x)),
      ),
    ].join(" ");
  },
  int_convert(a) {
    const x = intOf(a);
    return [
      tuple(i8.from_int(x), u8.from_int(x), i32.from_int(x), u32.from_int(x), u64.from_int(x)),
      tuple(new $Float(float.from_int(x)), new $F32(f32.from_int(x))),
    ].join(" ");
  },
  case: (a) => list(string.uppercase(textOf(a)), string.lowercase(textOf(a))),
  graphemes(a) {
    const text = textOf(a);
    return `${string.grapheme_length(text)} ${$debug(string.to_graphemes(text))}`;
  },
  text(a) {
    const text = textOf(a);
    return [
      string.length(text),
      list(string.trim(text), string.trim_start(text), string.trim_end(text), string.reverse(text)),
      $debug(string.words(text)),
      $debug(string.to_code_points(text)),
      $debug(string.to_code_point_values(text)),
      $debug(bytes.from_string(text)),
    ].join(" ");
  },
  text_pair(a, b) {
    const [x, y] = [textOf(a), textOf(b)];
    const parts = string.split(x, y);
    return [
      $debug(string.compare(x, y)),
      list(string.starts_with(x, y), string.ends_with(x, y), string.contains(x, y)),
      $debug(parts),
      $debug(string.split_once(x, y)),
      list(string.remove_prefix(x, y), string.remove_suffix(x, y), string.join(parts, y)),
    ].join(" ");
  },
  pad(a, b, c) {
    const [text, pad] = [textOf(a), textOf(b)];
    const n = intOf(c);
    const padded = [string.pad_start(text, n, pad), string.pad_end(text, n, pad)];
    return list(...padded, string.repeat(pad, n));
  },
  slice: (a, b, c) => $debug(string.slice(textOf(a), intOf(b), intOf(c))),
  utf8(a) {
    const data = bytesOf(a);
    const lossy = string.from_byte_range(data, 0, bytes.length(data));
    return `${$debug(string.from_bytes(data))} ${$debug(lossy)}`;
  },
  index_of: (a, b, c) => $debug(bytes.index_of(bytesOf(a), bytesOf(b), intOf(c))),
  read_integers(a, b) {
    const data = bytesOf(a);
    const offset = intOf(b);
    const read = (...kinds) => tuple(...kinds.map((kind) => bytes[`read_${kind}`](data, offset)));
    return [
      read("i8", "u16_be", "u16_le", "i16_be", "i16_le"),
      read("u32_be", "u32_le", "i32_be", "i32_le"),
      read("u64_be", "u64_le", "i64_be", "i64_le"),
    ].join(" ");
  },
  bigint_pair(a, b) {
    const [x, y] = [bigOf(a), bigOf(b)];
    const small = x[1].n === 0;
    const results = [
      bigText(bigint.add(...x, ...y)),
      bigText(bigint.sub(...x, ...y)),
      bigText(bigint.mul(...x, ...y)),
      bigText(bigint.gcd(...x, ...y)),
      small ? int.show(0 - x[0]) : bigint.show(0, bigint.negate(x[1])),
      small ? int.show(Math.abs(x[0])) : bigint.show(0, bigint.abs(x[1])),
    ];
    const divided = (mode) =>
      y[0] === 0 && y[1].n === 0 ? "Err(Nil)" : `Ok(${bigText(bigint.divide(...x, ...y, mode))})`;
    const same = x[0] === y[0] && $equal(x[1], y[1], AT);
    return [
      $debug(bigint.compare(...x, ...y)),
      `[${results.join(", ")}]`,
      `[${divided(0)}, ${divided(1)}]`,
      same ? "True" : "False",
    ].join(" ");
  },
  bigint_floor(a, b) {
    const [x, y] = [bigOf(a), bigOf(b)];
    const divided = (mode) => bigText(bigint.divide(...x, ...y, mode));
    return `[${divided(2)}, ${divided(3)}]`;
  },
  bigint_one(a, b, c) {
    const x = bigOf(a);
    return [
      $debug(bigint.to_base(...x, intOf(b))),
      float.show(bigint.to_float(...x)),
      tuple(bigint.to_i64(...x), bigint.to_u64(...x)),
      bigText(bigint.pow(...x, intOf(c))),
    ].join(" ");
  },
  bigint_parse(a, b) {
    const parsed = bigint.parse_base(textOf(a), intOf(b));
    const found = $listToArray(bigint.find_all(textOf(a))).map(bigText);
    return `${parsed.t === 0 ? `Ok(${bigText(parsed.f0)})` : "Err(Nil)"} [${found.join(", ")}]`;
  },
  digest(a, b) {
    const [key, data] = [bytesOf(a), bytesOf(b)];
    const codes = [1, 256, 384, 512];
    return [
      list(...codes.map((code) => digest.sys_hash(code, data))),
      list(...codes.map((code) => digest.sys_hmac(code, key, data))),
      digest.sys_crc32_update(0, data),
    ].join(" ");
  },
};

/** What scalars.cheby prints for `line`: an operation and three operands. */
export const apply = (line) => {
  const [name, ...operands] = line.split("\t");
  try {
    return operations[name](...operands);
  } catch (e) {
    if (e instanceof $Panic) return `PANIC ${e.message}`;
    throw e;
  }
};
