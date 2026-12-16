// The kernels of std/string.cheby (§3.5, ADR-0050). Positions and lengths
// count code points. What other files share is in runtime-js/string.mjs.

import { $compareText } from "../runtime-js/generic.mjs";
import { $listArray, $listOwning } from "../runtime-js/list.mjs";
import { $ErrNil, $None, $ok, $order, $some, $T2 } from "../runtime-js/rt.mjs";
import {
  $codePoints,
  $decode,
  $decodeStrict,
  $hasPairs,
  $isSpace,
  $length,
  $unitAt,
} from "../runtime-js/string.mjs";
import {
  $graphemeLength,
  $graphemes,
  $lowercase,
  $uppercase,
} from "../runtime-js/unicode_text.mjs";

export const length = (text) => $length(text);
export const grapheme_length = (text) => $graphemeLength(text);

// Comparing and searching. No text holds a lone surrogate, so a part is found
// only where its code points are.

export const compare = (a, b) => $order($compareText(a, b));
export const starts_with = (text, prefix) => text.startsWith(prefix);
export const ends_with = (text, suffix) => text.endsWith(suffix);
export const contains = (text, part) => text.includes(part);

// Splitting

export const split = (text, separator) =>
  $listOwning(separator === "" ? $codePoints(text) : text.split(separator));

export const split_once = (text, separator) => {
  // An empty separator is found behind the first code point.
  const at = separator === "" ? (text === "" ? -1 : $unitAt(text, 0, 1)) : text.indexOf(separator);
  if (at < 0) return $None;
  return $some(new $T2(text.slice(0, at), text.slice(at + separator.length)));
};

export const words = (text) => {
  const found = [];
  let start = -1;
  for (let i = 0; i < text.length; i++) {
    if ($isSpace(text.charCodeAt(i))) {
      if (start >= 0) found.push(text.slice(start, i));
      start = -1;
    } else if (start < 0) {
      start = i;
    }
  }
  if (start >= 0) found.push(text.slice(start));
  return $listOwning(found);
};

export const to_code_points = (text) => $listOwning($codePoints(text));
export const to_graphemes = (text) => $listOwning($graphemes(text));

// Building

export const add = (a, b) => a + b;

// `JSON.stringify` of a text without lone surrogates escapes what native
// escapes, in the same form: `"`, `\` and what is below U+0020.
export const add_json_quoted = (out, text) => out + JSON.stringify(text);

export const join = (parts, separator) => $listArray(parts).join(separator);

export const repeat = (text, count) => (count <= 0 || text === "" ? "" : text.repeat(count));

/** `missing` code points of `pad` over and over, the last copy cut. */
const padding = (missing, pad) => {
  const copies = pad.repeat(Math.ceil(missing / $length(pad)));
  return copies.slice(0, $unitAt(copies, 0, missing));
};

export const pad_start = (text, width, pad) => {
  const missing = width - $length(text);
  return missing <= 0 || pad === "" ? text : padding(missing, pad) + text;
};

export const pad_end = (text, width, pad) => {
  const missing = width - $length(text);
  return missing <= 0 || pad === "" ? text : text + padding(missing, pad);
};

// Trimming

const firstNoSpace = (text) => {
  let i = 0;
  while (i < text.length && $isSpace(text.charCodeAt(i))) i++;
  return i;
};

const lastNoSpace = (text, from) => {
  let i = text.length;
  while (i > from && $isSpace(text.charCodeAt(i - 1))) i--;
  return i;
};

export const trim = (text) => {
  const start = firstNoSpace(text);
  return text.slice(start, lastNoSpace(text, start));
};
export const trim_start = (text) => text.slice(firstNoSpace(text));
export const trim_end = (text) => text.slice(0, lastNoSpace(text, 0));

export const remove_prefix = (text, prefix) =>
  text.startsWith(prefix) ? text.slice(prefix.length) : text;
export const remove_suffix = (text, suffix) =>
  text.endsWith(suffix) ? text.slice(0, text.length - suffix.length) : text;

// Changing

export const lowercase = (text) => $lowercase(text);
export const uppercase = (text) => $uppercase(text);
/** Units on their way into a string. */
const units = new Uint16Array(4096);

export const reverse = (text) => {
  if ($hasPairs(text)) return $codePoints(text).reverse().join("");
  let out = "";
  if (text.length <= 64) {
    for (let i = text.length - 1; i >= 0; i--) out += text[i];
    return out;
  }
  for (let end = text.length; end > 0; end -= units.length) {
    const n = Math.min(end, units.length);
    for (let i = 0; i < n; i++) units[i] = text.charCodeAt(end - 1 - i);
    out += String.fromCharCode.apply(null, n === units.length ? units : units.subarray(0, n));
  }
  return out;
};

export const slice = (text, start, end) => {
  const from = start < 0 ? 0 : start;
  if (end <= from) return "";
  // Up to the first surrogate a code point is a unit, so only the units
  // before `end` matter.
  const head = end < text.length ? text.slice(0, end) : text;
  if (!$hasPairs(head)) return from === 0 ? head : head.slice(from);
  const first = $unitAt(text, 0, from);
  return text.slice(first, $unitAt(text, first, end - from));
};

// Bytes and code points

export const from_bytes = (data) => {
  const { u, s, n } = data;
  const text = $decodeStrict(u, s, s + n);
  return text === undefined ? $ErrNil : $ok(text);
};

export const from_byte_range = (data, start, end) => {
  const { u, s, n } = data;
  const from = start < 0 ? 0 : start;
  const to = end > n ? n : end;
  return to <= from ? "" : $decode(u, s + from, s + to);
};

export const to_code_point_values = (text) => {
  const values = [];
  for (let i = 0; i < text.length; i++) {
    const c = text.codePointAt(i);
    if (c > 0xffff) i++;
    values.push(c);
  }
  return $listOwning(values);
};

export const from_code_point_values = (values) => {
  let text = "";
  for (const c of $listArray(values)) {
    if (c < 0 || c > 0x10ffff || (c >= 0xd800 && c < 0xe000)) return $ErrNil;
    text += String.fromCodePoint(c);
  }
  return $ok(text);
};
