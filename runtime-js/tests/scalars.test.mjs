import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { apply } from "./scalars.mjs";
import { cases, hardCases } from "./scalars_cases.mjs";

// More cases than by default, and other ones:
// `CHEBY_SCALARS=2000 CHEBY_SEED=7 node --test runtime-js/tests/scalars.test.mjs`.
const COUNT = Number(process.env.CHEBY_SCALARS ?? 10);
const SEED = Number(process.env.CHEBY_SEED ?? 1);

const path = (name) => fileURLToPath(new URL(name, import.meta.url));
const cheby = process.env.CHEBY ?? path("../../target/debug/cheby");

/** What native prints for `lines`. */
const native = (lines) => {
  const directory = mkdtempSync(join(tmpdir(), "cheby-scalars-"));
  try {
    const input = join(directory, "lines.txt");
    writeFileSync(input, lines.join("\n"));
    const args = ["run", path("scalars.cheby"), "--", input];
    const { status, stdout, stderr } = spawnSync(cheby, args, {
      encoding: "utf8",
      maxBuffer: 2 ** 30,
    });
    assert.equal(status, 0, stderr);
    return stdout.split("\n");
  } finally {
    rmSync(directory, { recursive: true });
  }
};

/**
 * Whether native's result has an integer that an `Int` of JS does not hold,
 * so that JS panics instead (D-037).
 */
const isBeyond = (text) =>
  (text.match(/-?\d+/g) ?? []).some((digits) => !Number.isSafeInteger(Number(digits)));

const without = existsSync(cheby) ? false : `there is no ${cheby}`;

const compare = (lines) => {
  const expected = native(lines);
  assert.equal(expected.length, lines.length);
  for (const [i, line] of lines.entries()) {
    const actual = apply(line);
    if (actual === expected[i]) continue;
    if (actual === "PANIC integer overflow" && isBeyond(expected[i])) continue;
    assert.equal(actual, expected[i], line);
  }
};

test("scalars are those of native", { skip: without }, () => {
  compare(cases(SEED, COUNT));
});

test("the hard cases of math are those of native", { skip: without }, () => {
  const directory = path("../../crates/cheby_runtime/src/num/math/testdata/");
  const files = readdirSync(directory).filter((name) => name.endsWith(".wc"));
  assert.ok(files.length > 0);
  compare(files.flatMap((name) => hardCases(readFileSync(directory + name, "utf8"))));
});
