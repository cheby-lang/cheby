// `String`: a JS string without lone surrogates, whose positions and lengths
// count code points (ADR-0050). Here is what std's kernels and the rest of
// the runtime share: UTF-8 in both directions and positions.

/** A byte as two lower-case hex digits. */
export const $hex2 = (byte) => (byte < 16 ? "0" : "") + byte.toString(16);

// UTF-8

// Both keep a leading U+FEFF, as native does (D-366).
const lossy = new TextDecoder("utf-8", { ignoreBOM: true });
const strict = new TextDecoder("utf-8", { ignoreBOM: true, fatal: true });
const encoder = new TextEncoder();

// Up to these lengths a loop is faster than the host's coder.
const SHORT_DECODE = 16;
const SHORT_ENCODE = 24;

/** The text of `n` bytes of ASCII from `i`, or undefined at another byte. */
const decodeShort = (u, i, n) => {
  const end = i + n;
  let text = "";
  for (; i + 4 <= end; i += 4) {
    const a = u[i];
    const b = u[i + 1];
    const c = u[i + 2];
    const d = u[i + 3];
    if ((a | b | c | d) > 127) return undefined;
    text += String.fromCharCode(a, b, c, d);
  }
  for (; i < end; i++) {
    const a = u[i];
    if (a > 127) return undefined;
    text += String.fromCharCode(a);
  }
  return text;
};

/**
 * The text of the bytes of `u` from `start` up to `end`. Each part that is
 * not UTF-8 becomes U+FFFD, as the WHATWG decoder and native do it.
 */
export const $decode = (u, start, end) => {
  if (end - start <= SHORT_DECODE) {
    const text = decodeShort(u, start, end - start);
    if (text !== undefined) return text;
  }
  return lossy.decode(start === 0 && end === u.length ? u : u.subarray(start, end));
};

/** `$decode`, but undefined when the bytes are not UTF-8. */
export const $decodeStrict = (u, start, end) => {
  const text = $decode(u, start, end);
  if (!text.includes("\ufffd")) return text;
  // The bytes hold U+FFFD or something that is not UTF-8.
  try {
    return strict.decode(u.subarray(start, end));
  } catch (error) {
    if (error instanceof TypeError) return undefined;
    throw error;
  }
};

/** The UTF-8 bytes of `text`, a new `Uint8Array`. */
export const $encode = (text) => {
  const n = text.length;
  if (n > SHORT_ENCODE) return encoder.encode(text);
  const u = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    const c = text.charCodeAt(i);
    if (c > 127) return encoder.encode(text);
    u[i] = c;
  }
  return u;
};

// Code points

// V8 answers this at once for a string whose units all fit a byte, because
// it compiles an expression for such strings apart.
const SURROGATE = /[\ud800-\udfff]/;

const isHigh = (unit) => (unit & 0xfc00) === 0xd800;

/** Whether `text` holds a code point above U+FFFF. */
export const $hasPairs = (text) => SURROGATE.test(text);

/** The number of code points of `text`. */
export const $length = (text) => {
  let n = text.length;
  if (n > 16 && !SURROGATE.test(text)) return n;
  for (let i = text.length - 1; i > 0; i--) if (isHigh(text.charCodeAt(i - 1))) n--;
  return n;
};

/**
 * The index of the unit that is `count` code points after the unit `from`,
 * or the length of `text` when fewer follow.
 */
export const $unitAt = (text, from, count) => {
  const { length } = text;
  // Every code point has at least one unit.
  if (count >= length - from) return length;
  let i = from;
  for (let left = count; left > 0 && i < length; left--) i += isHigh(text.charCodeAt(i)) ? 2 : 1;
  return i;
};

/** The code points of `text` as an array of strings. */
export const $codePoints = (text) => ($hasPairs(text) ? Array.from(text) : text.split(""));

// White space

/**
 * Whether the unit `c` has Unicode's `White_Space` property (D-310, D-1092):
 * 25 code points, the same in every version of Unicode so far. JS's `\s` and
 * `trim` take U+FEFF too and leave out U+0085.
 */
export const $isSpace = (c) =>
  c <= 32
    ? c === 32 || (c >= 9 && c <= 13)
    : c >= 0x85 &&
      (c === 0x85 ||
        c === 0xa0 ||
        (c >= 0x1680 &&
          (c === 0x1680 ||
            (c >= 0x2000 && c <= 0x200a) ||
            c === 0x2028 ||
            c === 0x2029 ||
            c === 0x202f ||
            c === 0x205f ||
            c === 0x3000)));
