// `==`, hashing and debug text of every kind of value (§3.13), and the hash.

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  $Desc, $Dyn, $err, $Ext, $F32, $Float, $layout, $Nominal, $None, $ok, $some, $T2, $type,
} from "../rt.mjs";
import {
  $compareText, $debug, $equal, $fnWrap, $fnWrapped, $hash, $hashUnder,
} from "../generic.mjs";
import { $HashKey, $hashInt, $hashString, $hashing, $setHashKey } from "../hash.mjs";
import { $listOf } from "../list.mjs";
import { $mapOf, $setOf } from "../map.mjs";
import { $textF32 } from "../num.mjs";
import { panicOf, Probe, random } from "./support.mjs";

class Shape {
  constructor(t, f0, f1, f2, f3, f4) {
    this.t = t;
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
    this.f4 = f4;
  }
}
$type(
  Shape,
  $layout("app", "Shape", [
    { n: "Dot", f: null, s: "" },
    { n: "Circle", f: ["radius"], s: "f" },
    { n: "All", f: ["n", "big", "on", "small", "name"], s: "ilbsv" },
  ]),
);
const dot = new Shape(0);
const circle = (r) => new Shape(1, r);
const all = (...fields) => new Shape(2, ...fields);

const REACHED = "equality or hashing reached a function value or a handle";

test("debug text of every kind", () => {
  const cases = [
    [1, "1"],
    [-5n, "-5"],
    [undefined, "Nil"],
    [true, "True"],
    ["a\"{\n\t\\é\x01\x85", '"a\\"\\{\\n\\t\\\\é\\u{1}\\u{85}"'],
    [new $Float(1), "1.0"],
    [new $Float(-0), "-0.0"],
    [new $F32(Math.fround(0.1)), "0.1"],
    [new $T2(1, "x"), '(1, "x")'],
    [$some($None), "Some(None)"],
    [$ok(undefined), "Ok(Nil)"],
    [$err("no"), 'Err("no")'],
    [() => 1, "<fn>"],
    [$listOf([]), "[]"],
    [$listOf([1, 2]), "[1, 2]"],
    [$mapOf([["b", 1], ["a", 2]]), 'map::from_list([("a", 2), ("b", 1)])'],
    [$setOf([3, 10, 2]), "set::from_list([10, 2, 3])"],
    [dot, "Dot"],
    [circle(1.5), "Circle { radius: 1.5 }"],
    [
      all(1, 2n, false, Math.fround(0.3), "n"),
      'All { n: 1, big: 2, on: False, small: 0.3, name: "n" }',
    ],
  ];
  for (const [value, text] of cases) assert.equal($debug(value), text);
});

test("equality reads every field", () => {
  const a = all(1, 2n, true, 0.5, $listOf(["x"]));
  assert.equal($equal(a, all(1, 2n, true, 0.5, $listOf(["x"]))), true);
  assert.equal($equal(a, all(2, 2n, true, 0.5, $listOf(["x"]))), false);
  assert.equal($equal(a, all(1, 3n, true, 0.5, $listOf(["x"]))), false);
  assert.equal($equal(a, all(1, 2n, false, 0.5, $listOf(["x"]))), false);
  assert.equal($equal(a, all(1, 2n, true, 0.25, $listOf(["x"]))), false);
  assert.equal($equal(a, all(1, 2n, true, 0.5, $listOf(["y"]))), false);
  assert.equal($equal(a, dot), false);
});

test("floats are equal as §3.3.6 says, and equal floats hash alike", () => {
  for (const make of [circle, (x) => new $Float(x), (x) => new $F32(x)]) {
    assert.equal($equal(make(NaN), make(NaN)), true);
    assert.equal($equal(make(0), make(-0)), true);
    assert.equal($equal(make(0), make(1)), false);
    assert.equal($hash(make(NaN)), $hash(make(NaN)));
    assert.equal($hash(make(0)), $hash(make(-0)));
    assert.notEqual($hash(make(0)), $hash(make(1)));
  }
});

test("a function or a handle panics unless a difference comes first", () => {
  const f = () => 1;
  const pairs = [
    [f, f],
    [new $T2(1, f), new $T2(1, f)],
    [$listOf([f]), $listOf([f])],
    [$mapOf([[1, f]]), $mapOf([[1, f]])],
    [$some(new Probe(1)), $some(new Probe(1))],
    [new $Ext({}, "Db", null), new $Ext({}, "Db", null)],
  ];
  for (const [a, b] of pairs) {
    const panic = panicOf(() => $equal(a, b, "src/main.cheby:1:2"));
    assert.equal(panic.message, REACHED);
    assert.equal(panicOf(() => $hash(a)).message, REACHED);
  }
  assert.equal($equal(new $T2(1, f), new $T2(2, f)), false);
  assert.equal($equal($listOf([1, f]), $listOf([1])), false);
  assert.equal($debug($some(new Probe(1))), "Some(<Probe>)");
  assert.equal($debug(new $Ext({}, "Db", null)), "<Db>");
});

test("hooks replace what equality, hashing and debug text read", () => {
  class Bag {
    constructor(f0) {
      this.t = 0;
      this.f0 = f0;
    }
  }
  const hooks = [(a, b) => a.f0 % 10 === b.f0 % 10, (a) => a.f0 % 10, (a) => `bag ${a.f0}`];
  $type(Bag, $layout("app", "Bag", [{ n: "Bag", f: null, s: "i" }], hooks));
  assert.equal($equal(new Bag(1), new Bag(11)), true);
  assert.equal($equal($some(new Bag(1)), $some(new Bag(12))), false);
  assert.equal($hash(new Bag(1)), $hash(new Bag(11)));
  assert.equal($debug($some(new Bag(1))), "Some(bag 1)");
});

test("`dyn` values compare their types first", () => {
  const int = new $Desc(new $Nominal("Int", ""), []);
  const text = new $Desc(new $Nominal("String", ""), []);
  const list = (of) => new $Desc(new $Nominal("List", ""), [of]);
  const dyn = (d, v) => new $Dyn({ d }, v);
  assert.equal($equal(dyn(int, 1), dyn(int, 1)), true);
  assert.equal($equal(dyn(int, 1), dyn(text, "1")), false);
  assert.equal($equal(dyn(list(int), $listOf([])), dyn(list(text), $listOf([]))), false);
  assert.equal($equal(dyn(int, dyn(int, 1)), dyn(int, 1)), true);
  assert.equal($hash(dyn(int, dyn(int, 1))), $hash(dyn(int, 1)));
});

test("a value of any depth is compared, hashed and printed", () => {
  const deep = (end) => {
    let x = end;
    for (let i = 0; i < 200_000; i++) x = i % 2 === 0 ? $some(x) : $listOf([x]);
    return x;
  };
  assert.equal($equal(deep(1), deep(1)), true);
  assert.equal($equal(deep(1), deep(2)), false);
  assert.equal($hash(deep(1)), $hash(deep(1)));
  assert.equal($debug(deep(1)).length, 200_000 / 2 * 8 + 1);
  // What comes first in the value counts, at any depth.
  const f = () => 1;
  assert.equal(panicOf(() => $equal(new $T2(deep(f), 1), new $T2(deep(f), 2))).message, REACHED);
  assert.equal($equal(new $T2(deep(1), f), new $T2(deep(2), f)), false);
});

test("strings are ordered by code point", () => {
  const sorted = ["", "a", "ab", "b", "\u{e9}", "\u{ffff}", "\u{10000}", "\u{10ffff}"];
  for (let i = 0; i < sorted.length; i++) {
    for (let j = 0; j < sorted.length; j++) {
      assert.equal(Math.sign($compareText(sorted[i], sorted[j])), Math.sign(i - j));
    }
  }
});

test("F32 text takes the even one of two digits that are as close", () => {
  // As native prints them.
  const cases = [
    [0.000244140625, "0.00024414062"],
    [50331648, "50331650.0"],
    [67108872, "67108870.0"],
    [134217744, "134217740.0"],
    [-1433499.25, "-1433499.2"],
    [1.401298464324817e-45, "1.0e-45"],
    [3.4028234663852886e38, "3.4028235e38"],
  ];
  for (const [x, text] of cases) assert.equal($textF32(x), text);
});

/** HalfSipHash-1-3 over 32-bit words, written from its definition. */
const reference = (words, key, end) => {
  const M = 0xffffffffn;
  const rotate = (x, n) => ((x << n) | (x >> (32n - n))) & M;
  const k0 = BigInt(key.k0 >>> 0);
  const k1 = BigInt(key.k1 >>> 0);
  let [v0, v1, v2, v3] = [k0, k1, 0x6c796765n ^ k0, 0x74656462n ^ k1];
  const round = () => {
    v0 = (v0 + v1) & M;
    v1 = rotate(v1, 5n) ^ v0;
    v0 = rotate(v0, 16n);
    v2 = (v2 + v3) & M;
    v3 = rotate(v3, 8n) ^ v2;
    v0 = (v0 + v3) & M;
    v3 = rotate(v3, 7n) ^ v0;
    v2 = (v2 + v1) & M;
    v1 = rotate(v1, 13n) ^ v2;
    v2 = rotate(v2, 16n);
  };
  for (const word of words) {
    const m = BigInt(word >>> 0);
    v3 ^= m;
    round();
    v0 ^= m;
  }
  v2 ^= BigInt(end);
  for (let i = 0; i < 3; i++) round();
  return Number(BigInt.asIntN(32, v1 ^ v3));
};

test("the hash is HalfSipHash-1-3", () => {
  const next = random(5);
  for (let i = 0; i < 200; i++) {
    const key = new $HashKey(next(0xffffff) << 8, next(0xffffff));
    const n = (next(0xffffff) << 8) ^ next(0xffffff);
    assert.equal($hashInt(n, key), reference([n], key, 0xff));
    const wide = n * 4096 + 5;
    assert.equal($hashInt(wide, key), reference([wide | 0, Math.floor(wide / 2 ** 32)], key, 0xfd));
  }
  const key = new $HashKey(1, 2);
  assert.equal($hashString("", key), reference([0, 0], key, 0xff));
  assert.equal($hashString("abcd", key), reference([0x64636261, 4, 4 << 16], key, 0xff));
});

test("no two short strings give one hash", () => {
  const key = new $HashKey(3, 4);
  const seen = new Map();
  const letters = ["a", "\0", "\x80", "\u{100}", "\u{1f600}"];
  const visit = (s, n) => {
    const hash = $hashString(s, key);
    assert.equal(seen.has(hash), false, JSON.stringify([s, seen.get(hash)]));
    seen.set(hash, s);
    if (n > 0) for (const c of letters) visit(s + c, n - 1);
  };
  visit("", 5);
});

test("the hash key can be changed", () => {
  const a = new $HashKey(1, 2);
  const before = $setHashKey(a);
  assert.equal($hashing.key, a);
  assert.equal($hash("x"), $hashUnder("x", a));
  assert.equal($setHashKey(before), a);
});

test("a wrapper is found by its tag through the wrappers around a value (D-2822)", () => {
  const f = (x) => x * 2;
  assert.equal($fnWrapped(f, "fn(app::Port{_})"), false);
  const a = $fnWrap((x) => f(x), f, "fn(app::Port{_})");
  assert.equal(a(3), 6);
  assert.equal($fnWrapped(a, "fn(app::Port{_})"), true);
  assert.equal($fnWrapped(a, "fn(app::Small{_})"), false);
  const b = $fnWrap((x) => a(x), a, "fn(app::Small{_})");
  assert.equal($fnWrapped(b, "fn(app::Port{_})"), true);
  assert.equal($fnWrapped(b, "fn(app::Small{_})"), true);
});
