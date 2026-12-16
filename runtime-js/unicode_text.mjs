// Case mappings and grapheme clusters, with the tables of unicode.mjs, so that
// every host gives what native gives (D-310).

import {
  GRAPHEME_CLASSES,
  LOWERCASE,
  LOWERCASE_LONG,
  SIGMA_CLASSES,
  UPPERCASE,
  UPPERCASE_LONG,
} from "./unicode.mjs";

// Reading the tables

const numbers = (table) => table.split(" ").map(Number);

/** The code points that tables of classes cover: planes 0 and 1, and the start of plane 14. */
const LOW_END = 0x20000;
const HIGH_START = 0xe0000;
const HIGH_END = 0xe1000;

/** The class of each code point, 0 outside the runs of `table`. */
const readClasses = (table) => {
  const runs = numbers(table);
  const low = new Uint8Array(LOW_END);
  const high = new Uint8Array(HIGH_END - HIGH_START);
  let from = 0;
  for (let i = 0; i < runs.length; i += 3) {
    const start = from + runs[i];
    from = start + runs[i + 1];
    if (start < LOW_END) low.fill(runs[i + 2], start, from);
    else high.fill(runs[i + 2], start - HIGH_START, from - HIGH_START);
  }
  return { low, high };
};

const classIn = ({ low, high }, c) => {
  if (c < LOW_END) return low[c];
  return c >= HIGH_START && c < HIGH_END ? high[c - HIGH_START] : 0;
};

/** What each code point that changes is mapped to. */
const readMappings = (table, longTable) => {
  const map = new Map();
  const runs = numbers(table);
  let start = 0;
  for (let i = 0; i < runs.length; i += 4) {
    start += runs[i];
    for (let k = 0; k < runs[i + 1]; k++) {
      const c = start + k * runs[i + 2];
      map.set(c, String.fromCodePoint(c + runs[i + 3]));
    }
  }
  const long = numbers(longTable);
  for (let i = 0; i < long.length; i += 2 + long[i + 1]) {
    map.set(long[i], String.fromCodePoint(...long.slice(i + 2, i + 2 + long[i + 1])));
  }
  return map;
};

/** A table that is read when it is first asked for. */
const lazily = (read) => {
  let table;
  return () => (table === undefined ? (table = read()) : table);
};

const uppercase = lazily(() => readMappings(UPPERCASE, UPPERCASE_LONG));
const lowercase = lazily(() => readMappings(LOWERCASE, LOWERCASE_LONG));
const sigmaClasses = lazily(() => readClasses(SIGMA_CLASSES));
const graphemeClasses = lazily(() => readClasses(GRAPHEME_CLASSES));

// Case

// Text whose mappings no version of Unicode will change, because every letter
// in it has its counterpart or stands in a script without case: the host maps
// it as the tables do, and faster. Capital sigma is left out: its lower case
// depends on the code points around it. tests/unicode.test.mjs compares both.
const HOST_CASE =
  /^[\0-\x7f\xa0-\u0137\u0139-\u017f\u0391-\u03a1\u03a4-\u03a9\u03ac-\u03ce\u0400-\u052f\u1e00-\u1e95\u1ea0-\u1eff\u2010-\u205e\u3000-\u9fff\uac00-\ud7a3]*$/;

const mapped = (text, map) => {
  let out = "";
  for (const c of text) {
    const to = map.get(c.codePointAt(0));
    out += to === undefined ? c : to;
  }
  return out;
};

/** The full upper-case mapping of `text`. */
export const $uppercase = (text) =>
  HOST_CASE.test(text) ? text.toUpperCase() : mapped(text, uppercase());

/** The full lower-case mapping of `text`. */
export const $lowercase = (text) => {
  if (HOST_CASE.test(text)) return text.toLowerCase();
  const map = lowercase();
  if (!text.includes("Σ")) return mapped(text, map);
  let out = "";
  let i = 0;
  for (const c of text) {
    if (c === "Σ") {
      // Final_Sigma: after a cased letter and before none.
      out += casedBefore(text, i) && !casedAfter(text, i + 1) ? "ς" : "σ";
    } else {
      const to = map.get(c.codePointAt(0));
      out += to === undefined ? c : to;
    }
    i += c.length;
  }
  return out;
};

const CASED = 1;
const IGNORABLE = 2;

/** Whether the last code point before `i` that counts is a cased letter. */
const casedBefore = (text, i) => {
  const classes = sigmaClasses();
  while (i > 0) {
    i--;
    const unit = text.charCodeAt(i);
    if ((unit & 0xfc00) === 0xdc00) i--;
    const class_ = classIn(classes, text.codePointAt(i));
    if (class_ !== IGNORABLE) return class_ === CASED;
  }
  return false;
};

/** Whether the first code point from `i` that counts is a cased letter. */
const casedAfter = (text, i) => {
  const classes = sigmaClasses();
  while (i < text.length) {
    const c = text.codePointAt(i);
    const class_ = classIn(classes, c);
    if (class_ !== IGNORABLE) return class_ === CASED;
    i += c > 0xffff ? 2 : 1;
  }
  return false;
};

// Grapheme clusters (UAX #29, extended)

// The classes of GRAPHEME_CLASSES.
const CR = 1;
const LF = 2;
const CONTROL = 3;
const EXTEND = 4;
const EXTEND_CONJUNCT = 5;
const LINKER = 6;
const ZWJ = 7;
const REGIONAL = 8;
const PREPEND = 9;
const SPACING = 10;
const HANGUL_L = 11;
const HANGUL_V = 12;
const HANGUL_T = 13;
const HANGUL_LV = 14;
const HANGUL_LVT = 15;
const PICTOGRAPH = 16;
const CONSONANT = 17;
const PLAIN_LINKER = 18;

const SYLLABLES = 0xac00;
const SYLLABLES_END = 0xd7a4;

const graphemeClass = (classes, c) => {
  if (c >= SYLLABLES && c < SYLLABLES_END) {
    return (c - SYLLABLES) % 28 === 0 ? HANGUL_LV : HANGUL_LVT;
  }
  return classIn(classes, c);
};

/** Whether Hangul of the class `after` continues a syllable after `before`. */
const hangulJoins = (before, after) => {
  if (before === HANGUL_L) return after >= HANGUL_L && after <= HANGUL_LVT && after !== HANGUL_T;
  if (before === HANGUL_V || before === HANGUL_LV) return after === HANGUL_V || after === HANGUL_T;
  return (before === HANGUL_T || before === HANGUL_LVT) && after === HANGUL_T;
};

/** The index behind the cluster of `text` that starts at `i`. */
const clusterEnd = (text, i, classes) => {
  const { length } = text;
  const first = text.codePointAt(i);
  i += first > 0xffff ? 2 : 1;
  if (i >= length) return length;
  // Below U+0300 only CR and LF go together.
  if (first < 0x300 && first !== 13 && text.charCodeAt(i) < 0x300) return i;
  let before = graphemeClass(classes, first);
  if (before === CR) return text.charCodeAt(i) === 10 ? i + 1 : i;
  if (before === LF || before === CONTROL) return i;
  // Whether a pictograph and then only Extend came last, and then a ZWJ.
  let pictograph = before === PICTOGRAPH;
  let joiner = false;
  // Whether a linker of conjuncts and then only Extend came last. The linker
  // needs no consonant before it since Unicode 18.
  let linked = before === LINKER || before === PLAIN_LINKER;
  // Whether an odd number of regional indicators came last.
  let odd = before === REGIONAL;
  while (i < length) {
    const c = text.codePointAt(i);
    const after = graphemeClass(classes, c);
    if (after >= EXTEND && after <= ZWJ) {
      joiner = after === ZWJ && pictograph;
      pictograph = pictograph && after !== ZWJ;
      if (after === LINKER) linked = true;
      else if (after === EXTEND) linked = false;
      odd = false;
    } else {
      const joins =
        after === SPACING ||
        (before === PREPEND && (after === 0 || after > CONTROL)) ||
        (after === PICTOGRAPH && joiner) ||
        (after === CONSONANT && linked) ||
        (after === REGIONAL && odd) ||
        hangulJoins(before, after);
      if (!joins) return i;
      pictograph = after === PICTOGRAPH;
      joiner = false;
      linked = after === PLAIN_LINKER;
      odd = after === REGIONAL && !odd;
    }
    before = after;
    i += c > 0xffff ? 2 : 1;
  }
  return length;
};

// In a text without these every unit is a cluster: below U+0300 only CR and LF
// go together.
const JOINS = /[\r\u0300-\uffff]/;

/** The extended grapheme clusters of `text`. */
export const $graphemes = (text) => {
  if (!JOINS.test(text)) return text.split("");
  const classes = graphemeClasses();
  const clusters = [];
  for (let i = 0; i < text.length; ) {
    const end = clusterEnd(text, i, classes);
    clusters.push(text.slice(i, end));
    i = end;
  }
  return clusters;
};

/** The number of extended grapheme clusters of `text`. */
export const $graphemeLength = (text) => {
  if (!JOINS.test(text)) return text.length;
  const classes = graphemeClasses();
  let n = 0;
  for (let i = 0; i < text.length; n++) i = clusterEnd(text, i, classes);
  return n;
};
