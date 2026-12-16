// The lines that scalars.test.mjs gives to scalars.mjs and to scalars.cheby:
// edge cases first, then cases drawn from a seed.

// Drawing

/** 64 random bits at a time, by SplitMix64. */
const source = (seed) => {
  let state = BigInt(seed);
  const mask = (1n << 64n) - 1n;
  return () => {
    state = (state + 0x9e3779b97f4a7c15n) & mask;
    let z = state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & mask;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & mask;
    return z ^ (z >> 31n);
  };
};

const view = new DataView(new ArrayBuffer(8));

/** A float as Cheby writes it. */
const written = (x) => {
  if (!Number.isFinite(x)) return Number.isNaN(x) ? "NaN" : x > 0 ? "inf" : "-inf";
  if (Object.is(x, -0)) return "-0.0";
  const text = String(x).replace("e+", "e");
  if (text.includes(".")) return text;
  return text.includes("e") ? text.replace("e", ".0e") : `${text}.0`;
};

const codes = (text) => Array.from(text, (c) => c.codePointAt(0)).join(" ");

// Edge cases

const FLOATS = [
  "0.0 -0.0 1.0 5.0e-324 2.2250738585072014e-308 1.7976931348623157e308 9007199254740991.0",
  "9007199254740992.0 9007199254740993.0 1.0e21 1.0e22 1.0e15 1.0e16 1.0e17 0.1 0.5 1.5 2.5 -0.5",
  "-1.5 562949953421312.25 1.0e-5 1.0e-7 0.0001 inf -inf NaN 9223372036854775807.0",
  "-9223372036854775808.0 0.3 1.0e100 4.35 1.005 123456789012345680.0",
].join(" ").split(" ");

const F32S = [
  "0.0 -0.0 1.4e-45 3.4028235e38 1.17549435e-38 -1433499.25 16777216.0 16777217.0 8388608.5",
  "0.1 1.0e10 1.0e16 1.0e17 inf NaN 33554432.0 9.5367431640625e-7",
].join(" ").split(" ");

const FLOAT_TEXTS = [
  "|+1|-|1|1.|1.0|.5|1e5|1.0e5|1.0E5|1.0e+5|1.0e-5|-1.5|+1.5|inf|-inf|+inf|nan|NaN|-nan|infinity",
  "1_000.0| 1.0|1.0 |0x10|1.0e|00.5|000001.50000|1.0e400|1.0e-400|-1.0e400",
  "1.0e99999999999999999999|0.0e99999999999999|1.7976931348623158e308|1.7976931348623159e308",
  "2.4703282292062327e-324|2.4703282292062328e-324|٣|1.٣|3.4028235677973366e38|3.4028235e38|3.40282357e38|7.0e-46",
  "7.006492321624086e-46|1.00000005960464477539062500001|1.000000059604644775390625",
  "1.000000178813934326171875|16777217.0|16777217.00000000000000000001",
  "16777218.99999999999999999999999",
].join("|").split("|");

const INT_TEXTS = [
  "|-|+5|-0|0|00012|ff|FF|zz|Zz|-80|128|-128|-129|255|256|1_0| 1|1 |0x1f|٣|9007199254740991",
  "9007199254740992|-9007199254740991|-9007199254740992|9223372036854775807|9223372036854775808",
  "-9223372036854775808|-9223372036854775809|18446744073709551615|18446744073709551616|2147483647",
  "2147483648|-2147483648|-2147483649|4294967295|4294967296|65535|65536|😀|1😀",
].join("|").split("|");

const INTS = [
  0, 1, -1, 2, -2, 7, 255, 256, 2147483647, -2147483648, 2147483648, 4294967295, 4294967296,
  -4294967296, 9007199254740991, -9007199254740991, 9007199254740990, 4503599627370496,
  -4503599627370496, 94906265, 94906266, 94906267,
];

const BASES = [2, 3, 7, 8, 10, 16, 20, 32, 35, 36, 0, 1, 37, -1];

const SPACES = [
  9, 10, 11, 12, 13, 32, 0x85, 0xa0, 0x1680, 0x2000, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
  0xfeff, 0x200b, 0x180e,
];

/** At least one code point of every class of grapheme clusters. */
const CLUSTER_PARTS = [
  13, 10, 0, 0x200d, 0x200d, 0x300, 0x302, 0x1100, 0x1160, 0x11a8, 0xac00, 0xac01, 0x1f1e6, 0x1f1e7,
  0x600, 0x903, 0x915, 0x94d, 0x93c, 0x9cd, 0x995, 0xd4d, 0xd15, 0x1f468, 0x2764, 0xfe0f, 0x1f3fb,
  0xa9, 65, 0xe0061, 0x110bd, 0x1193f, 0xe33, 0x200c, 0x1f680, 0x1b44, 0x1b13, 0x103a, 0x1039,
  0x1000, 0x17d2, 0x1780, 0x1cf5, 0x11a3a,
];

/** Code points around a capital sigma that decide its lower case. */
const SIGMA_PARTS = [
  0x3a3, 0x3a3, 0x2e, 0x27, 0xad, 0x300, 0x345, 0x1d165, 0x200d, 32, 0x3a, 0x130,
];

/**
 * The lines. Each operation gets its edge cases and `count` times its weight
 * drawn cases.
 */
export const cases = (seed, count) => {
  const next = source(seed);
  const below = (n) => Number(next() % BigInt(n));
  const pick = (items) => items[below(items.length)];
  /** Calls one of `makers`. */
  const one = (...makers) => pick(makers)();
  const many = (n, make) => Array.from({ length: n }, make);

  const lines = [];
  /** `make` gets the number of the case and gives the operands. */
  const add = (name, weight, make, edges = 0) => {
    for (let i = 0; i < edges + weight * count; i++) {
      const operands = [make(i)].flat();
      while (operands.length < 3) operands.push("");
      lines.push([name, ...operands].join("\t"));
    }
  };
  const orEdge = (edges, make) => (i) => (i < edges.length ? edges[i] : make());

  // Floats

  const bits64 = () => {
    view.setBigUint64(0, next());
    return view.getFloat64(0);
  };
  const bits32 = () => {
    view.setUint32(0, below(2 ** 32));
    return view.getFloat32(0);
  };
  const plain = () => (below(2e6) - 1e6) / pick([1, 2, 4, 8, 10, 100, 1000, 1e5]);
  const float = () =>
    written(one(bits64, plain, () => plain() * Math.PI, () => below(1e9) * 2 ** below(40), bits32));
  const f32 = () =>
    written(
      one(
        bits32,
        () => Math.fround(plain()),
        () => Math.fround(plain() * Math.PI),
        () => below(2 ** 24) * 2 ** (below(60) - 30),
      ),
    );
  const digits = (n) => many(n, () => below(10)).join("");
  const longFloat = () => {
    const exponent = below(2) ? `e${below(700) - 350}` : "";
    return `${pick(["", "-"])}${digits(1 + below(20))}.${digits(1 + below(30))}${exponent}`;
  };
  /** Halfway between two `F32`s, or just above. */
  const halfway = () => {
    const x = Math.abs(bits32());
    view.setFloat32(0, x);
    view.setUint32(0, view.getUint32(0) + 1);
    const middle = x / 2 + view.getFloat32(0) / 2;
    if (!Number.isFinite(middle) || x === 0) return "1.0";
    const places = Math.min(100, Math.max(1, 30 - Math.floor(Math.log10(middle))));
    return middle.toFixed(places) + pick(["", "0000000001"]);
  };
  add("float_show", 20, orEdge(FLOATS, float), FLOATS.length);
  add("f32_show", 20, orEdge(F32S, f32), F32S.length);
  const floatText = orEdge(FLOAT_TEXTS, () => one(longFloat, halfway, halfway, f32, float));
  add("float_parse", 10, (i) => codes(floatText(i)), FLOAT_TEXTS.length);
  add("f32_parse", 10, (i) => codes(floatText(i)), FLOAT_TEXTS.length);
  const PLACES = [0, 1, 2, 3, 5, 10, 17, 20, 21, 30, 50, 100, 101, 150, 330, 400, 1100, -1, -5];
  add("to_fixed", 8, (i) => [orEdge(FLOATS, float)(i), pick(PLACES)], FLOATS.length);
  add("float_round", 6, orEdge(FLOATS, float), FLOATS.length);
  add("f32_round", 6, orEdge(F32S, f32), F32S.length);
  add("float_arithmetic", 8, (i) => [orEdge(FLOATS, float)(i), one(() => pick(FLOATS), float)], 30);
  add("f32_arithmetic", 8, (i) => [orEdge(F32S, f32)(i), one(() => pick(F32S), f32)], 17);

  const SCALES = [1e-9, 1e-3, 0.1, 1, 3, 10, 100, 700, 1e4, 1e6, 1e15];
  const angle = () =>
    written(
      one(
        () => ((below(2e9) - 1e9) / 1e9) * pick(SCALES),
        bits64,
        () => ((1 + below(1000)) * Math.PI) / pick([1, 2, 4]),
      ),
    );
  add("math", 30, orEdge(FLOATS, angle), FLOATS.length);
  const base = () =>
    written(
      one(
        () => (below(1e9) / 1e8) * pick([1, 1, -1, 1e-5, 1e5, 1e100]),
        () => below(40) - 20,
        bits64,
        () => 1 + (below(2e6) - 1e6) / 1e9,
      ),
    );
  const exponent = () =>
    written(
      one(
        () => ((below(2e9) - 1e9) / 1e8) * pick([1, 1, 30]),
        () => below(40) - 20,
        () => (below(80) - 40) / pick([2, 4]),
        bits64,
      ),
    );
  const pairs = FLOATS.flatMap((x) => FLOATS.map((y) => [x, y]));
  add("pow_atan2", 30, orEdge(pairs, () => [base(), exponent()]), pairs.length);

  // Integers

  const int = () =>
    one(
      () => pick(INTS),
      () => Number(BigInt.asIntN(2 + below(52), next())),
      () => below(200) - 100,
    );
  const digitText = () =>
    pick(["", "", "-"]) +
    one(
      () => digits(1 + below(21)),
      () => BigInt.asUintN(1 + below(66), next() * next()).toString(pick([2, 3, 16, 20, 36])),
      () => String(below(300)),
      () => next().toString(36).toUpperCase(),
    );
  const edgeTexts = INT_TEXTS.flatMap((text) =>
    [10, 16, 36, pick(BASES)].map((base) => [codes(text), base]),
  );
  const drawnText = () => [codes(digitText()), pick([10, 10, 16, 36, 2, 3, 20])];
  const textAndBase = orEdge(edgeTexts, drawnText);
  add("int_parse", 8, textAndBase, edgeTexts.length);
  add("sized_parse", 8, textAndBase, edgeTexts.length);
  add("int_base", 4, (i) => [int(), i < 60 ? pick(BASES) : 2 + below(35)], 60);
  add("int_bits", 10, () => [int(), int()]);
  add("int_shl", 8, () => [int(), below(66) - 1]);
  add("int_shr", 8, () => [int(), below(66) - 1]);
  const powers = () =>
    one(() => below(12), () => below(70), () => -below(5), () => 1e15 + below(4));
  add("int_pow", 8, () => [one(() => below(40) - 20, int, () => below(4000) - 2000), powers()]);
  add("int_wrapping", 8, () => [int(), int()]);
  add("int_mul", 8, () => [int(), int()]);

  /** An integer of `bits` bits, often next to a power of two. */
  const sized = (bits, signed) => () => {
    const fit = (n) => (signed ? BigInt.asIntN(bits, n) : BigInt.asUintN(bits, n));
    return one(
      () => fit(next()),
      () => fit((1n << BigInt(below(bits))) + BigInt(below(3) - 1)),
      () => fit(signed ? 1n << BigInt(bits - 1) : -1n),
      () => BigInt(below(5)),
    );
  };
  const pairOf = (make) => () => [make(), make()];
  add("i8", 6, pairOf(sized(8, true)));
  add("i32", 6, pairOf(sized(32, true)));
  add("u32", 6, pairOf(sized(32, false)));
  add("i64", 6, pairOf(sized(64, true)));
  add("u64", 6, pairOf(sized(64, false)));
  for (const bits of [8, 32, 64]) {
    const operands = () => [sized(bits, true)(), sized(bits, false)(), below(bits + 1)];
    add(`shift_${bits}`, 5, operands);
  }
  add("int_convert", 5, int);

  // Text and bytes

  const point = () =>
    one(
      () => 97 + below(6),
      () => 97 + below(6),
      () => below(0x250),
      () => pick(SPACES),
      () => 0x370 + below(0x200),
      () => below(0xd800),
      () => 0xe000 + below(0x2000),
      () => 0x1f300 + below(0x700),
      () => 0x10000 + below(0x10000),
    );
  const text = (longest) => many(below(longest + 1), point);
  const spaced = (points) => points.join(" ");
  /** Every code point that may have case, 40 to a text. */
  const everyPoint = (i) =>
    spaced(many(40, (_, k) => i * 40 + k).filter((c) => c < 0xd800 || c > 0xdfff));
  const cased = () =>
    one(() => pick(SIGMA_PARTS), () => 65 + below(60), point, () => 0x10400 + below(80));
  const EVERY = 0x20000 / 40;
  add("case", 10, (i) => (i < EVERY ? everyPoint(i) : spaced(many(1 + below(10), cased))), EVERY);
  const part = () => (below(12) ? pick(CLUSTER_PARTS) : point());
  add("graphemes", 60, () => spaced(many(1 + below(9), part)));
  add("text", 8, () => spaced(text(14)));
  const few = () => many(below(12), () => pick([97, 98, 0x1f600, 0xffff, 0xe000]));
  add("text_pair", 12, () => {
    const whole = one(() => text(12), few);
    const start = below(whole.length + 1);
    const inside = whole.slice(start, start + below(3));
    return [spaced(whole), spaced(below(5) ? inside : text(3))];
  });
  add("pad", 5, () => [spaced(text(6)), spaced(text(3)), below(18) - 3]);
  const bound = () => pick([below(24), below(24), -below(5), Number.MAX_SAFE_INTEGER]);
  const letters = () => many(below(30), () => 97 + below(20));
  add("slice", 8, () => [spaced(one(() => text(20), letters)), bound(), bound()]);
  const UTF8_PARTS = [0xe0, 0xed, 0xef, 0xbb, 0xbf, 0xbd, 0xf0, 0xf4, 0x9f, 0xa0, 0x8f, 0x90, 0xc0];
  const byte = () =>
    one(
      () => below(256),
      () => 97,
      () => 0xc2 + below(30),
      () => 0x80 + below(64),
      () => pick(UTF8_PARTS),
    );
  const utf8 = () => [...new TextEncoder().encode(String.fromCodePoint(...text(9)))];
  const shortBytes = () => many(below(10), byte);
  const longBytes = () => many(17 + below(20), byte);
  add("utf8", 20, () => spaced(one(shortBytes, longBytes, utf8)));
  const bit = () => below(2);
  add("index_of", 10, () => [
    spaced(many(below(30), bit)),
    spaced(many(below(5), bit)),
    below(36) - 3,
  ]);
  const data = (n) => spaced(many(n, () => below(256)));
  add("read_integers", 5, () => [data(below(14)), below(12) - 1]);

  // BigInt

  const big = () =>
    one(
      int,
      () => BigInt.asIntN(1 + below(400), many(7, next).reduce((a, b) => a * b)),
      () => pick([1n, -1n]) * ((1n << BigInt(below(300))) + BigInt(below(3) - 1)),
      () => below(5) - 2,
    );
  add("bigint_pair", 12, () => {
    const x = big();
    return [x, below(8) ? big() : x];
  });
  add("bigint_floor", 6, () => [big(), BigInt(big()) * 2n + 1n]);
  // Around the largest float, and then any.
  const roundedFloat = (i) => (1n << 1024n) - (1n << 970n) + BigInt(i - 1);
  add("bigint_one", 8, (i) => [i < 3 ? roundedFloat(i) : big(), 2 + below(35), below(30) - 3], 3);
  const longText = () =>
    one(
      digitText,
      () => pick(["", "-"]) + digits(1 + below(200)),
      () => pick(["", "-"]) + many(1 + below(90), () => below(36).toString(36)).join(""),
      () => `${digits(3)}-${digits(20)}--${digits(2)}é-${digits(30)}-`,
    );
  add("bigint_parse", 8, () => [codes(longText()), pick([10, 10, 36, 36, 16, 2, pick(BASES)])]);

  const KEYS = [0, 1, 20, 63, 64, 65, 127, 128, 129, 200];
  const LENGTHS = [0, 1, 3, 55, 56, 63, 64, 65, 111, 112, 119, 120, 128, 300];
  add("digest", 2, () => [data(pick(KEYS)), data(pick(LENGTHS))]);
  return lines;
};

/** A float of C's hexadecimal form, as Cheby writes it. */
const fromHex = (text) => {
  const [, sign, rest] = /^([+-]?)(.*)$/.exec(text.trim());
  if (rest.endsWith("nan")) return "NaN";
  const parts = /^0x([0-9a-f]*)\.?([0-9a-f]*)p([+-]?\d+)$/i.exec(rest);
  let x = rest === "inf" ? Infinity : Number(rest);
  if (parts !== null) {
    const [, whole, fraction, power] = parts;
    const exponent = Number(power) - 4 * fraction.length;
    // In two steps, so that neither factor is out of range.
    const half = Math.trunc(exponent / 2);
    x = Number(BigInt(`0x${whole}${fraction}`)) * 2 ** half * 2 ** (exponent - half);
  }
  return written(sign === "-" ? -x : x);
};

/**
 * The lines for a file of hard cases of CORE-MATH, which have one or two
 * arguments on a line. A function of one argument gets it with both signs.
 */
export const hardCases = (text) =>
  text
    .split("\n")
    .filter((line) => line !== "" && !line.startsWith("#"))
    .flatMap((line) => {
      const [x, y] = line.split(",");
      if (y !== undefined) return [`pow_atan2\t${fromHex(x)}\t${fromHex(y)}\t`];
      const size = x.replace(/^[+-]/, "");
      return [`math\t${fromHex(size)}\t\t`, `math\t${fromHex(`-${size}`)}\t\t`];
    });
