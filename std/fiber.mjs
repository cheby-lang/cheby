// The kernels of std/fiber.cheby. The scheduler, runtime-js/sched.mjs, does the
// work.

import { $Panic, $T3, $world } from "../runtime-js/rt.mjs";
import { $isBrowser } from "../runtime-js/host.mjs";
import {
  cancel,
  cancelSpawned,
  checkMade,
  join,
  runScope,
  self,
  spawn,
  spawnDetached,
  yieldNow,
} from "../runtime-js/sched.mjs";

/** A generator, since every scope may wait for its fibers. */
export const scope_run$s = runScope;

export const take_failure = () => {
  const fiber = self();
  const { kind, panic } = fiber.failure;
  const result =
    panic === null ? new $T3(kind, "", "") : new $T3(kind, panic.message, panic.location);
  fiber.failure = null;
  return result;
};

export const sys_spawn = spawn;

/** A fiber has no stack of its own here, so the size does nothing (D-232). */
export const sys_spawn_with_stack = (owner, _bytes, f) => spawn(owner, f);

export const sys_spawn_detached = spawnDetached;

export const sys_join = join;

export const sys_cancel = (owner) => {
  checkMade(owner);
  cancelSpawned(owner);
};

export const sys_yield_now = yieldNow;

export const sys_raise = (text, place) => {
  throw new $Panic(text, place);
};

// Interrupts (D-1073, D-2285)

const isWindows = !$isBrowser && globalThis.process.platform === "win32";

/**
 * The signals that ask a program to end. On Windows they are the console's
 * events: Ctrl-C, Ctrl-Break, and its close, which the host calls SIGHUP
 * (D-3153).
 */
const SIGNALS = isWindows ? ["SIGINT", "SIGBREAK", "SIGHUP"] : ["SIGINT", "SIGTERM"];

/** The status of a process that Ctrl-C ended on Windows. */
const CONTROL_C_EXIT = 0xc000013a;

/** The scopes that the first signal cancels, while none has come. */
const armed = new Set();

/**
 * The first signal, once it has come: how many of the scopes it cancelled
 * are still open, and whether each one so far ended as if nothing had
 * happened.
 */
let first = null;

const install = () => {
  for (const name of SIGNALS) globalThis.process.on(name, arrived);
};

/** Gives the signals the action they had before. */
const restore = () => {
  for (const name of SIGNALS) globalThis.process.off(name, arrived);
};

const arrived = (signal) => {
  restore();
  first = { signal, left: armed.size, unnoticed: true };
  const reached = [...armed];
  armed.clear();
  for (const scope of reached) {
    scope.armed = settle;
    cancel(scope);
  }
};

/**
 * A scope that the signal cancelled has closed. When none of them noticed,
 * the signal takes its usual action after all.
 */
const settle = (succeeded) => {
  first.left--;
  if (!succeeded) first.unnoticed = false;
  if (first.left === 0 && first.unnoticed) {
    const { process } = globalThis;
    if (isWindows) process.exit(CONTROL_C_EXIT);
    process.kill(process.pid, first.signal);
  }
};

export const sys_arm_interrupt = (owner) => {
  checkMade(owner);
  // No signal reaches a case of a property (D-2056).
  if ($world.current !== null) return;
  if ($isBrowser || first !== null || self().run.isTest) return;
  if (armed.size === 0) install();
  armed.add(owner);
  owner.armed = () => {
    armed.delete(owner);
    if (armed.size === 0) restore();
  };
};
