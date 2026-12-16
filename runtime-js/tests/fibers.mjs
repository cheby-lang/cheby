// What the tests of the scheduler share: hand-written forms of the code that
// the compiler generates.

import { $P } from "../rt.mjs";
import { startRun } from "../sched.mjs";

/** The result of a kernel that may wait, in a generator. */
export function* wait(result, at) {
  return result === $P ? yield at : result;
}

/** A function value whose code may suspend. */
export const fn = (g) => {
  const f = () => {
    throw new Error("a suspending function was called plainly");
  };
  f.g = g;
  return f;
};

/** The value of a run of the generator function `g`, or a failed assertion. */
export const value = async (g) => {
  const outcome = await startRun(fn(g));
  if (outcome.kind === "broken") throw outcome.error;
  if (outcome.kind !== "value") throw new Error(JSON.stringify(outcome));
  return outcome.value;
};

export const outcome = (g) => startRun(fn(g));
