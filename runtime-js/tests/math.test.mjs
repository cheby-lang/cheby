import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

import { $atan2, $cos, $exp, $ln, $pow, $sin, $tan } from "../math.mjs";

// scalars.test.mjs compares the results with those of native. Here are the
// error bounds of the quick phase, which decide whether it may answer: a wrong
// one gives a wrong last digit once in billions of calls, which no comparison
// of results finds.

/** math.mjs with its inner functions exported. */
const inner = await (async () => {
  const names = [
    ..."quickSinCos quickLn quickExp quickTan sinCosCore lnCore".split(" "),
    ..."fastExp fastTan second BOUND LOW".split(" "),
  ];
  const source = readFileSync(new URL("../math.mjs", import.meta.url), "utf8")
    .replace('"./math_tables.mjs"', JSON.stringify(new URL("../math_tables.mjs", import.meta.url)))
    .concat(`export { ${names.join(", ")} };\n`);
  const directory = mkdtempSync(join(tmpdir(), "cheby-math-"));
  try {
    const path = join(directory, "math.mjs");
    writeFileSync(path, source);
    return await import(pathToFileURL(path).href);
  } finally {
    rmSync(directory, { recursive: true });
  }
})();

const COUNT = Number(process.env.CHEBY_SCALARS ?? 10) * 2000;

/** Fractions from a seed, with all their 53 bits drawn. */
const fractions = (seed) => {
  let state = BigInt(seed);
  return () => {
    state = BigInt.asUintN(64, state * 6364136223846793005n + 1442695040888963407n);
    return Number(state >> 11n) / 2 ** 53;
  };
};

/** How far `quick()` is from `core()`, as a part of the bound it gives. */
const errorOf = (quick, core) => {
  const { second, BOUND, LOW } = inner;
  const high = quick();
  // The next call writes them again.
  const [low, bound] = [second[LOW], second[BOUND]];
  const { hi, lo } = core();
  return Math.abs(high - hi + (low - lo)) / bound;
};

/** Small, usual and large angles, and those next to multiples of π/2. */
const angles = function* () {
  const next = fractions(1);
  for (let i = 0; i < COUNT; i++) {
    yield (next() - 0.5) * [2, 20, 2e6][i % 3];
    const multiple = ((1 + Math.floor(next() * 1e5)) * Math.PI) / 2;
    yield multiple * (1 + (next() - 0.5) * 1e-9);
  }
};

test("the quick sine and cosine are within their bounds", () => {
  for (const x of angles()) {
    for (const odd of [0, 1]) {
      const error = errorOf(
        () => inner.quickSinCos(x, odd),
        () => inner.sinCosCore(x, odd),
      );
      assert.ok(error < 0.8, `${x} ${odd}: ${error}`);
    }
  }
});

test("the quick logarithm is within its bound", () => {
  const next = fractions(2);
  for (let i = 0; i < COUNT; i++) {
    const near = [0.02, 1e-10, 1e-15][i % 3];
    for (const x of [2 ** (2000 * next() - 1000), 1 + (next() - 0.5) * near]) {
      if (x === 1) continue;
      const error = errorOf(
        () => inner.quickLn(x),
        () => inner.lnCore(x),
      );
      assert.ok(error < 0.8, `${x}: ${error}`);
    }
  }
});

test("the quick tangent and exponential are those of the fast phase", () => {
  const next = fractions(3);
  const check = (x, quick, fast) => {
    // Null is a phase that could not decide.
    if (quick !== null && fast !== null) assert.equal(quick, fast, String(x));
  };
  for (const x of angles()) {
    check(x, inner.quickTan(x), inner.fastTan(x));
    const y = (next() - 0.5) * 1400;
    check(y, inner.quickExp(y), inner.fastExp(y));
  }
});

test("exact results and special cases", () => {
  assert.equal($pow(9, 1.5), 27);
  assert.equal($pow(2, -1074), 5e-324);
  assert.equal($pow(10, 22), 1e22);
  assert.equal($pow(NaN, 0), 1);
  assert.equal($pow(1, NaN), 1);
  assert.equal($pow(-8, 1 / 3), NaN);
  assert.ok(Object.is($pow(-0, 3), -0));
  assert.equal($exp(-Infinity), 0);
  assert.equal($ln(0), -Infinity);
  assert.equal($ln(-1), NaN);
  assert.ok(Object.is($sin(-0), -0));
  assert.equal($cos(0), 1);
  assert.ok(Object.is($tan(-0), -0));
  assert.equal($atan2(0, -1), Math.PI);
  assert.equal($sin(1e22), -0.8522008497671888);
});
