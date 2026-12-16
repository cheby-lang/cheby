// What the tests of std::process share: the kernels in a shorter form.

import assert from "node:assert/strict";

import { $listOf } from "../list.mjs";
import { $f, $None, $some, $T2 } from "../rt.mjs";
import * as process from "../../std/process.mjs";
import { wait } from "./fibers.mjs";

export const INHERIT = 0;
export const DISCARD = 1;
export const PIPE = 2;
export const AS_STDOUT = 4;

const option = (x) => (x === undefined ? $None : $some(x));
/** The code and the file of a stream, which is a code or a `File`. */
const stream = (x) => (typeof x === "number" ? [x, $None] : [3, $f($some(x))]);

/** The result of starting `program`. `env` maps a name to its value or to null. */
export const start = (program, args = [], options = {}) => {
  const { dir, clear = false, env = {}, stdin = DISCARD, stdout = PIPE, stderr = DISCARD } = options;
  const edits = Object.entries(env).map(([k, v]) => new $T2(k, v === null ? $None : $some(v)));
  const streams = [stdin, stdout, stderr].flatMap(stream);
  return wait(
    process.sys_start(program, $listOf([...args]), option(dir), clear, $listOf(edits), ...streams, 0),
  );
};

/** A child that started. */
export function* started(...args) {
  const { t, f0 } = yield* start(...args);
  assert.equal(t, 0, `error ${f0?.f0} ${f0?.f1}`);
  return f0;
}
export const sh = (script, options) => started("sh", ["-c", script], options);

/** "code N", "signal N" or "error KIND". */
export function* ending(child) {
  const { t, f0 } = yield* wait(process.sys_wait(child, 0));
  if (t === 1) return `error ${f0.f0}`;
  return `${f0.f0 === 0 ? "code" : "signal"} ${f0.f1}`;
}
