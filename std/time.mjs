// The kernels of std/time.cheby. A case of a property has a clock of its own
// (D-1836).

import { $T2, $world } from "../runtime-js/rt.mjs";
import { sleep } from "../runtime-js/sched.mjs";
import { isBound } from "./context.mjs";

/** A time in milliseconds as whole seconds and the nanoseconds after them. */
const parts = (ms) => {
  const seconds = Math.floor(ms / 1000);
  const rest = Math.floor((ms - seconds * 1000) * 1e6);
  return new $T2(seconds, Math.min(Math.max(rest, 0), 999_999_999));
};

/** What no reading is, for a context that has a clock (D-1597). */
const provided = new $T2(0, -1);

/** The wall clock since 1970. The caller's code is for native's decision points. */
export const sys_now = (_caller) =>
  $world.current === null ? parts(Date.now()) : $world.current.wall();

export const sys_monotonic = () =>
  $world.current === null ? parts(performance.now()) : $world.current.monotonic();

export const sys_now_unless_provided = (identity, caller) =>
  isBound(identity) ? provided : sys_now(caller);

export const sys_monotonic_unless_provided = (identity) =>
  isBound(identity) ? provided : sys_monotonic();

export const sys_sleep = sleep;
