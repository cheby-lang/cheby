// The scheduler: fibers, scopes, cancellation, waits and timers ($10, D-2270
// to D-2272). A fiber is a chain of generators joined by `yield*`. The driver
// runs one at a time at the bottom of the host's stack.
//
// For the author of a kernel that waits:
//
//     export const sys_read = (file) => {
//       if (ready) return result;           // nothing to wait for
//       const me = current();               // throws when the fiber is cancelled
//       const op = start((e, n) => wake(me, result(e, n)));
//       return park(() => op.abort(), "file::read");
//     };
//
// `current()` gives the token of the fiber's next wait, so a late callback of
// a wait that was cancelled finds its token used and does nothing. `wake`
// tells whether it ended the wait, so a kernel can close what came too late.
//
// Full stack (D-2277): the host may throw its error of a full stack at any
// call. A kernel therefore changes state only in assignments after its last
// call, or after `$room()`, which fails before anything has changed.

import {
  $bounceS,
  $Cancel,
  $drop,
  $dup,
  $ErrNil,
  $Handle,
  $isStackOverflow,
  $ok,
  $P,
  $Panic,
  $room,
  $settle,
  $T,
  $world,
} from "./rt.mjs";
import { $Exit, $flushOut, $isBrowser, $writeErr } from "./host.mjs";
import { $deadlockReport, $locate, $overflow, $panicReport, $unknown } from "./report.mjs";

/** The cancellation that every unwinding fiber throws. */
export const CANCEL = new $Cancel();

// Fibers, scopes and waits

/** No key is bound. std/context.mjs makes every other one. */
export const $noBindings = { a: [] };

/** One fiber. Its fields change in the driver, or in a kernel it runs. */
class Fiber {
  constructor(f, args, home, run) {
    /** The function it calls, whose count the call takes over. */
    this.f = f;
    this.args = args;
    /** The generator at the bottom of its chain, or null before the start. */
    this.it = null;
    /** The wait it is in, or the one that its kernel prepares. */
    this.w = null;
    /** The scope whose end a cancellation unwinds it to (D-667). */
    this.target = null;
    /** The scope it was spawned into, and the innermost one that is open. */
    this.home = home;
    this.scope = home;
    /** The program or the test it belongs to. */
    this.run = run;
    /** What joins it, or null for a detached or a root fiber. */
    this.cell = null;
    /** Its neighbours in the scope's list of members. */
    this.before = null;
    this.after = null;
    /** The next runnable fiber. */
    this.next = null;
    /** Its bindings (std/context.mjs). */
    this.ctx = $noBindings;
    /** Its seeded stream: whether it has one, the state, the spawns so far. */
    this.streamOn = false;
    this.streamState = 0n;
    this.spawns = 0;
    /** The streams it had outside, innermost first. */
    this.outer = null;
    /** What a selector took for it, until `take_selected` reads it. */
    this.selected = undefined;
    /** Why its last failed scope failed, until `take_failure` reads it. */
    this.failure = null;
    /** The location of its call into std, while it does not run ($at). */
    this.at = undefined;
    /**
     * The case of a property it belongs to, what the case knows of it, and
     * the property that it runs (runtime-js/case.mjs), or null.
     */
    this.world = null;
    this.member = null;
    this.property = null;
  }
}

/** The debug text of a handle is its name in angle brackets. */
const named = (c, name) => {
  c.prototype.$name = name;
  return c;
};

/** One scope, which is also the handle `fiber::Scope`. */
export class Scope extends $Handle {
  constructor(parent, owner) {
    // The scope around the whole program, or a detached fiber, is nobody's.
    super(owner !== null);
    this.parent = parent;
    this.owner = owner;
    this.depth = parent === null ? 0 : parent.depth + 1;
    /** The fibers spawned into it that have not ended. */
    this.first = null;
    this.last = null;
    /** The open scopes directly inside it. */
    this.inner = null;
    this.before = null;
    this.after = null;
    /** Why it failed first: `{ kind, panic }`, kind 1 for an expired limit, or null. */
    this.cause = null;
    this.cancelled = false;
    this.ended = false;
    /** The wait of its owner for the last member. */
    this.waiter = null;
    this.timer = null;
    /** What `until_interrupted` set: a function that its close calls. */
    this.armed = null;
    /** The case whose body it runs, and its name in a case's report, or null. */
    this.encloses = null;
    this.label = null;
  }
}
named(Scope, "Scope");

const failing = (s) => s.cancelled || s.cause !== null;

/** The handle `fiber::Fiber`: the result of a fiber, and who waits for it. */
export class Joinable extends $Handle {
  constructor() {
    super();
    /** 0 while the fiber runs, 1 with a value, 2 when it failed. */
    this.state = 0;
    this.value = undefined;
    this.waiters = null;
  }
  $free() {
    const { value } = this;
    this.value = undefined;
    $drop(value);
  }
}
named(Joinable, "Fiber");

/** A list of waits or of the arms of a selector's waits, oldest first. */
export class Queue {
  constructor() {
    this.head = null;
    this.tail = null;
  }
}

// What a wait of a case's fiber waits for (runtime-js/case.mjs)
/** Another fiber or a timer. */
export const INSIDE = 0;
/** The system: the other fibers of the case act meanwhile. */
export const OUTSIDE = 1;
/** The host, inside the fiber's turn: no other fiber of the case acts. */
export const IN_TURN = 2;

/**
 * One wait of a fiber. It is its own entry in a queue. An entry has `w`, the
 * wait, its neighbours, and `x`, what it waits with, such as a value to send.
 */
class Wait {
  constructor(fiber) {
    this.fiber = fiber;
    /** FRESH, PARKED, WON, CANCELLED or DEAD. */
    this.state = FRESH;
    /** The result, or what is thrown when `bad`. */
    this.value = undefined;
    this.bad = false;
    /** Called once, between fibers, when the wait was cancelled. */
    this.cancel = null;
    /** Whether a cancellation ends it. Only the end of a scope holds. */
    this.holds = false;
    /** Makes the result from the wait when the fiber goes on, or null. */
    this.finish = null;
    this.timer = null;
    /** The entries of a selector's arms, or null. */
    this.arms = null;
    this.op = "";
    this.at = undefined;
    this.kind = INSIDE;
    // As an entry of a queue
    this.w = this;
    this.x = undefined;
    this.queue = null;
    this.prev = null;
    this.next = null;
  }
}
/** Prepared by a kernel. */
const FRESH = 0;
/** The fiber has stopped, and the wait can be won once. */
const PARKED = 1;
/** Its result is there. */
const WON = 2;
/** A cancellation ended it. */
const CANCELLED = 3;
/** Nobody will go on from it. */
const DEAD = 4;

/** Adds `entry` to the end of `queue`. */
export const enqueue = (queue, entry) => {
  const { tail } = queue;
  entry.queue = queue;
  entry.prev = tail;
  if (tail === null) queue.head = entry;
  else tail.next = entry;
  queue.tail = entry;
};

/** Takes `entry` out of its queue, if it is still in one. */
const unlink = (entry) => {
  const { queue, prev, next } = entry;
  if (queue === null) return;
  if (prev === null) queue.head = next;
  else prev.next = next;
  if (next === null) queue.tail = prev;
  else next.prev = prev;
  entry.queue = null;
  entry.prev = null;
  entry.next = null;
};

// The run queue

/** The fiber that runs, or null between fibers. */
let running = null;

/** The runnable fibers, first in, first out. */
let head = null;
let tail = null;

/** Whether the driver runs, and whether a host task that runs it will come. */
let driving = false;
let scheduled = false;

/**
 * Makes `fiber` runnable, behind those that are. A case of a property holds
 * its fibers back, and lets one of them run at a time (D-1832, D-2263).
 */
const ready = (fiber) => {
  if (fiber.world === null || !fiber.world.holds(fiber)) runSoon(fiber);
};

/** `ready` without asking the fiber's case, for the case itself. */
export const runSoon = (fiber) => {
  if (tail === null) head = fiber;
  else tail.next = fiber;
  tail = fiber;
  if (!driving && !scheduled) {
    scheduled = true;
    queueMicrotask(drive);
  }
};

/** The one place that chooses which fiber runs next. */
const nextFiber = () => {
  const fiber = head;
  if (fiber !== null) {
    head = fiber.next;
    if (head === null) tail = null;
    fiber.next = null;
  }
  return fiber;
};

/** Makes `world` the case of the code that runs from now on, or null. */
const visit = (world) => {
  const { current } = $world;
  if (current !== null) current.leave();
  $world.current = world;
  if (world !== null) world.enter();
};

/** Puts the running fiber into the case `world` as `member`, or takes it out. */
export const moveTo = (world, member) => {
  running.world = world;
  running.member = member;
  visit(world);
};

/** The fiber that runs: its context, its stream, what it selected. */
export const self = () => running;

/**
 * The location of the innermost call of a std function that may wait, as
 * generated code sets it before such a call in a user's function. A kernel
 * that a user's function calls itself gives the location in its `yield`. A
 * deadlock's report reads both, and nothing else does (D-724).
 */
export const $at = { l: undefined };

// Waiting

/** Throws the cancellation when the running fiber has one to deliver. */
export const checkCancel = () => {
  if (running.target !== null) throw CANCEL;
};

/**
 * The token of the next wait of the running fiber. It throws when the fiber
 * is cancelled, so call it before the operation starts, once per wait.
 */
export const current = () => {
  if (running.target !== null) throw CANCEL;
  return (running.w = new Wait(running));
};

/**
 * The token of a wait that nothing cancels, for the end of a scope or of a
 * case. The kernel returns `$P`.
 */
export const hold = (op) => {
  const w = new Wait(running);
  w.holds = true;
  w.op = op;
  return (running.w = w);
};

/**
 * Makes the running fiber runnable again at once, behind those that a case
 * lets run first. `finish` gives the kernel's result then.
 */
export const stepBack = (finish) => {
  const w = new Wait(running);
  w.finish = finish;
  w.state = WON;
  running.w = w;
  return $P;
};

/**
 * Makes the running fiber wait, with the token of `current()` or a new one.
 * `cancel` is called once, with no arguments, when the wait is cancelled, and
 * may be null. `op` is the name of the operation in a deadlock's report. The
 * kernel returns the result of `park`.
 */
export const park = (cancel = null, op = "std") => {
  const w = running.w === null ? current() : running.w;
  w.op = op;
  w.cancel = cancel;
  w.kind = OUTSIDE;
  return $P;
};

/** Makes the wait that `result` may stand for one inside the fiber's turn. */
export const inTurn = (result) => {
  if (result === $P) running.w.kind = IN_TURN;
  return result;
};

/**
 * Ends the wait `w` with `value`. It is false, and does nothing, when the wait
 * has ended already.
 */
export const wake = (w, value) => {
  if (w.state > PARKED) return false;
  w.value = value;
  if (w.state === PARKED) {
    w.state = WON;
    ready(w.fiber);
  } else {
    // The kernel still runs. The driver sees it when the fiber stops.
    w.state = WON;
  }
  return true;
};

/** `wake` that throws `error` into the fiber. */
export const wakeThrow = (w, error) => {
  if (w.state > PARKED) return false;
  w.bad = true;
  return wake(w, error);
};

/**
 * Ends the parked wait of the entry `e` with `value` and takes `e` out of its
 * queue, while a fiber runs. It calls nothing, unless a case is open, so it
 * does everything or, when the stack is full, nothing.
 */
export const serve = (e, value) => {
  const { w, queue, prev, next } = e;
  if (prev === null) queue.head = next;
  else prev.next = next;
  if (next === null) queue.tail = prev;
  else next.prev = prev;
  e.queue = null;
  e.prev = null;
  e.next = null;
  w.value = value;
  w.state = WON;
  const { fiber } = w;
  if (fiber.world !== null && fiber.world.holds(fiber)) return;
  if (tail === null) head = fiber;
  else tail.next = fiber;
  tail = fiber;
  if (!driving && !scheduled) {
    scheduled = true;
    queueMicrotask(drive);
  }
};

/** The first entry of `queue` whose wait can be won, or null. */
export const firstParked = (queue) => {
  let e = queue.head;
  while (e !== null && e.w.state !== PARKED) e = e.next;
  return e;
};

// Cases of a property

/**
 * What a kernel that may wait does, `run`, on `handle` or on null. In a case
 * of a property another fiber may go first (D-2041).
 */
export const decide = (op, handle, run) =>
  $world.current === null ? run() : $world.current.decide(op, handle, run);

/** Panics in a case of a property when `handle` was made outside it (D-2055). */
export const checkMade = (handle) => {
  if ($world.current !== null) $world.current.check(handle);
};

/** The same for a kernel that cannot wait, and looks whether it would have to. */
export const glance = (handle) => {
  if ($world.current === null) return;
  $world.current.check(handle);
  $world.current.glance();
};

// The driver

/** How long fibers run before the host gets its turn, in milliseconds. */
const SLICE = 4;

/** Looks at the clock at most once in this many switches of fast fibers. */
const LONGEST_STRIDE = 16;

const drive = () => {
  scheduled = false;
  if (driving) return;
  driving = true;
  let before = performance.now();
  const until = before + SLICE;
  let stride = 1;
  let left = 1;
  for (;;) {
    const fiber = nextFiber();
    if (fiber === null) break;
    if (!fiber.run.ended) step(fiber);
    if (--left === 0) {
      const now = performance.now();
      if (now >= until) {
        if (head !== null) laterTask();
        break;
      }
      // Fibers that switch fast are not timed at every switch.
      stride = now - before < stride * 0.02 ? Math.min(stride * 2, LONGEST_STRIDE) : 1;
      left = stride;
      before = now;
    }
  }
  driving = false;
  // What the host calls meanwhile belongs to no case.
  if ($world.current !== null) visit(null);
  setHostTimer();
};

/** Runs `drive` in a new host task, after the host's other work (D-2270). */
const laterTask = () => {
  scheduled = true;
  hostTask();
};
const hostTask = (() => {
  if (typeof setImmediate === "function") return () => setImmediate(drive);
  const { port1, port2 } = new MessageChannel();
  port1.onmessage = drive;
  return () => port2.postMessage(null);
})();

/** Runs `fiber` until it waits or ends. */
const step = (fiber) => {
  const { w } = fiber;
  fiber.w = null;
  running = fiber;
  if (fiber.world !== $world.current) visit(fiber.world);
  $at.l = fiber.at;
  let value;
  let thrown = false;
  try {
    let result = w === null ? start(fiber) : resume(fiber, w);
    // A function in tail position left its call to its caller (D-2282).
    while (result !== null && result.done && result.value === $T) {
      fiber.it = $bounceS();
      result = fiber.it.next();
    }
    if (result === null || !result.done) {
      stop(fiber, result === null ? undefined : result.value);
      running = null;
      return;
    }
    value = result.value;
  } catch (e) {
    value = e;
    thrown = true;
  }
  if (fiber.w !== null) forget(fiber);
  if (fiber.property !== null && !(value instanceof $Exit)) {
    // A cancellation or a panic passed a property, whose case has to end.
    const w = new Wait(fiber);
    w.state = WON;
    fiber.w = w;
    fiber.it = abandoned(fiber, value, thrown);
    fiber.at = $at.l;
    ready(fiber);
    running = null;
    return;
  }
  try {
    // The host's timers and callbacks see a whole state: nothing here can
    // meet a full stack, because the driver is at its bottom.
    if (thrown) fail(fiber, value);
    else end(fiber, 1, value);
    $settle();
  } catch (e) {
    broken(fiber.run, e);
  }
  running = null;
};

/** Ends the property that `fiber` left open, and then goes on as the fiber did. */
function* abandoned(fiber, value, thrown) {
  if (fiber.property.close() === $P) yield undefined;
  if (thrown) throw value;
  return value;
}

/** Calls the fiber's function. The result has the form of a generator's. */
const start = (fiber) => {
  const { f, args } = fiber;
  if (fiber.target !== null) throw CANCEL;
  // The fiber holds its function until it ends, as on native, so what the
  // function captures lives as long.
  $dup(f);
  fiber.args = null;
  if (f.g === undefined) {
    return { done: true, value: args === null ? f() : f(...args) };
  }
  fiber.it = args === null ? f.g() : f.g(...args);
  return fiber.it.next();
};

/** Goes on from the wait `w`. Null when the fiber waits again. */
const resume = (fiber, w) => {
  const { it } = fiber;
  if (w.timer !== null) stopTimer(w.timer);
  if (w.queue !== null) unlink(w);
  if (w.arms !== null) for (const arm of w.arms) unlink(arm);
  if (w.state === CANCELLED) {
    if (w.cancel !== null) w.cancel();
    return it.throw(CANCEL);
  }
  if (w.bad) return it.throw(w.value);
  if (w.finish === null) return it.next(w.value);
  let value;
  try {
    value = w.finish(w);
  } catch (e) {
    return it.throw(e);
  }
  return value === $P ? null : it.next(value);
};

/** The fiber has yielded: its wait can be won from now on. */
const stop = (fiber, at) => {
  const { w } = fiber;
  if (w === null) throw new Error("a fiber yielded and waits for nothing");
  fiber.at = $at.l;
  w.at = at !== undefined ? at : $at.l;
  if (w.state === FRESH) {
    w.state = PARKED;
    if (fiber.world !== null) fiber.world.parked(fiber);
  } else ready(fiber);
};

/** Gives up the wait that a kernel of `fiber` prepared before it threw. */
const forget = (fiber) => {
  const { w } = fiber;
  w.state = DEAD;
  unlink(w);
  if (w.timer !== null) stopTimer(w.timer);
  if (w.arms !== null) for (const arm of w.arms) unlink(arm);
  fiber.w = null;
};

/** Ends `fiber`, whose code threw `e`. */
const fail = (fiber, e) => {
  $contractReset();
  if (e instanceof $Exit) {
    endRun(fiber.run, { kind: "exit", status: e.status });
    return;
  }
  const error = $isStackOverflow(e) ? $overflow(e) : e;
  if (error instanceof $Panic) {
    $locate(error);
    const { home } = fiber;
    if (home.parent !== null) {
      if (fiber.world !== null) fiber.world.panicked(fiber, error);
      recordPanic(fiber, home, error);
    } else if (fiber !== home.run.root && !fiber.world?.detachedPanicked(error)) {
      // Nobody else learns of a detached fiber's panic (§10.4).
      $flushOut();
      $writeErr($panicReport(error));
    }
  } else if (error !== CANCEL) {
    broken(fiber.run, error);
    return;
  }
  end(fiber, 2, error);
};

/** Ends `fiber` with state 1 and its value, or with state 2 and the error. */
const end = (fiber, state, value) => {
  const { home, cell, run } = fiber;
  $drop(fiber.f);
  fiber.f = null;
  // A full stack can leave scopes that never closed. Their fibers have no
  // scope to fail any more, so they are cancelled.
  if (fiber.scope !== home) abandon(fiber, home);
  if (fiber === run.root) {
    endRun(
      run,
      state === 1
        ? { kind: "value", value }
        : value === CANCEL
          ? { kind: "cancelled", report: run.report }
          : { kind: "panic", panic: value },
    );
    return;
  }
  if (cell === null) {
    if (state === 1) $drop(value);
    home.ended = true;
    run.detached.delete(home);
  } else {
    cell.state = state;
    if (state === 1) {
      if (cell.h > 0) cell.value = value;
      else $drop(value);
    }
    const { waiters } = cell;
    if (waiters !== null) {
      for (let w = waiters.head; w !== null; w = w.next) wake(w, undefined);
    }
  }
  fiber.target = null;
  $drop(fiber.ctx);
  fiber.ctx = $noBindings;
  if (cell !== null) leave(fiber, home);
  if (fiber.world !== null) fiber.world.ended(fiber);
};

/** Takes `fiber` out of `s`, and wakes the owner when it was the last. */
const leave = (fiber, s) => {
  const { before, after } = fiber;
  if (before === null) s.first = after;
  else before.after = after;
  if (after === null) s.last = before;
  else after.before = before;
  fiber.before = null;
  fiber.after = null;
  if (s.first === null && s.waiter !== null) {
    const w = s.waiter;
    s.waiter = null;
    wake(w, undefined);
  }
};

/** Cancels the scopes of `fiber` inside `until` that will never close. */
const abandon = (fiber, until) => {
  const { target } = fiber;
  for (let s = fiber.scope; s !== until; s = s.parent) {
    cancel(s);
    stopTimer(s.timer);
    if (s.armed !== null) s.armed(false);
    s.ended = true;
    if (s.before === null) s.parent.inner = s.after;
    else s.before.after = s.after;
    if (s.after !== null) s.after.before = s.before;
    // `until` waits for its fibers.
    for (let member = s.first; member !== null; ) {
      const next = member.after;
      if (member.scope === s) member.scope = until;
      adopt(until, member);
      member = next;
    }
  }
  fiber.scope = until;
  fiber.target = target;
};

/** Makes `fiber` the last member of `s`. */
const adopt = (s, fiber) => {
  fiber.home = s;
  fiber.before = s.last;
  fiber.after = null;
  if (s.last === null) s.first = fiber;
  else s.last.after = fiber;
  s.last = fiber;
};

// Cancellation (§10.7, ADR-0069)

/**
 * Gives `fiber` the scope `target` to unwind to, unless it already unwinds
 * further, and ends its wait.
 */
const reach = (fiber, target) => {
  if (fiber.target === null || fiber.target.depth > target.depth) fiber.target = target;
  const { w } = fiber;
  if (w === null || w.state !== PARKED || w.holds) return;
  w.state = CANCELLED;
  ready(fiber);
};

/** Cancels `target`: its fibers, its owner, and every scope inside it. */
export const cancel = (target) => {
  walk(target, [target]);
};

const walk = (target, scopes) => {
  while (scopes.length > 0) {
    const s = scopes.pop();
    if (s.ended) continue;
    s.cancelled = true;
    for (let fiber = s.first; fiber !== null; fiber = fiber.after) reach(fiber, target);
    reach(s.owner, target);
    for (let inner = s.inner; inner !== null; inner = inner.after) scopes.push(inner);
    if (s.encloses !== null) s.encloses.cancelDetached();
  }
};

/**
 * `fiber::cancel`: cancels the fibers that were spawned into `s` so far, with
 * the scopes inside them. The scope itself goes on (D-1060).
 */
export const cancelSpawned = (s) => {
  if (s.ended || failing(s)) return;
  $room();
  const scopes = [];
  for (let fiber = s.first; fiber !== null; fiber = fiber.after) reach(fiber, s);
  for (let inner = s.inner; inner !== null; inner = inner.after) {
    if (inner.owner !== s.owner) scopes.push(inner);
  }
  walk(s, scopes);
  checkCancel();
};

/** The outermost scope from `s` up that fails, or null. */
export const outermostFailing = (s) => {
  let found = null;
  for (let t = s; t !== null; t = t.parent) if (failing(t)) found = t;
  return found;
};

/**
 * What a fiber does that learns that its wait can never succeed: it unwinds
 * when a scope around it fails, since that is why (D-668, D-670).
 */
export const checkChain = () => {
  const target = outermostFailing(running.scope);
  if (target !== null) reach(running, target);
  checkCancel();
};

/** The scope `s` learns of a panic of `fiber`, and fails if it is the first. */
const recordPanic = (fiber, s, panic) => {
  if (failing(s)) return;
  if (fiber.target !== null && fiber.target.depth <= s.depth) return;
  s.cause = { kind: 0, panic };
  cancel(s);
};

// Scopes (§10.2)

/**
 * `fiber::scope` and `fiber::timeout`: opens a scope, calls `body` with it, and
 * closes it when every fiber in it has ended (D-665, D-666). The result is
 * `Ok` with the body's value, or `Err(Nil)` when the scope failed, whose reason
 * is then in the fiber. It takes `body` over, as native's does: what only the
 * body captures is released when the body has ended, not after the fibers.
 */
export function* runScope(timed, seconds, nanoseconds, body) {
  // The close needs the room that the opening has.
  $room();
  const fiber = running;
  const { scope: parent, ctx, outer, world, property } = fiber;
  const isDrawing = world !== null && world.drawer === fiber;
  const s = new Scope(parent, fiber);
  const at = $at.l;
  const level = contractLevel;
  if (failing(parent)) s.cancelled = true;
  s.after = parent.inner;
  if (s.after !== null) s.after.before = s;
  parent.inner = s;
  fiber.scope = s;
  $dup(ctx);
  if (timed) {
    const ms = span(seconds, nanoseconds);
    if (world !== null) s.timer = world.arm(seconds, nanoseconds, cancel, s, "fiber::timeout");
    // A limit that has passed ends the body's first wait.
    else if (ms <= 0) cancel(s);
    else if (ms !== Infinity) s.timer = after(ms, cancel, s);
  }

  let value;
  let error = null;
  try {
    $dup(s);
    value = body.g === undefined ? body(s) : yield* body.g(s);
    if (value === $T) value = yield* $bounceS();
  } catch (e) {
    error = $isStackOverflow(e) ? $overflow(e) : e;
    // Neither a full stack nor an exit leaves the program's own state.
    if (!(error instanceof $Panic) && error !== CANCEL) throw error;
    if (fiber.w !== null) forget(fiber);
    if (fiber.scope !== s) abandon(fiber, s);
    if (error !== CANCEL) {
      if (fiber.world !== null) fiber.world.panicked(fiber, error);
      recordPanic(fiber, s, error);
    }
    // What unwound out of a check did not leave it (D-2895).
    contractLevel = level;
  }

  $at.l = at;
  const op = timed ? "fiber::timeout" : "fiber::scope";
  if (fiber.world !== null && fiber.world.decidesAtClose(s) && fiber.world.pause(op)) {
    yield undefined;
  }
  while (s.first !== null) {
    s.waiter = hold(op);
    yield undefined;
  }
  if (error !== null && error.location === null) {
    // The host's text of a full stack is read where the stack is empty.
    const w = new Wait(fiber);
    w.state = WON;
    w.x = error;
    w.finish = located;
    fiber.w = w;
    yield undefined;
  }
  s.ended = true;
  fiber.scope = parent;
  if (s.before === null) parent.inner = s.after;
  else s.before.after = s.after;
  if (s.after !== null) s.after.before = s.before;
  $drop(fiber.ctx);
  fiber.ctx = ctx;
  while (fiber.outer !== outer) popStream();
  stopTimer(s.timer);
  if (fiber.world !== null) {
    // A draw that started inside the scope and did not end is over (D-1986).
    if (!isDrawing && fiber.world === world && world.drawer === fiber) world.drawer = null;
    if (error !== null && fiber.world === world) world.unwound(fiber, s);
  }
  if (error !== null && fiber.property !== null) {
    // A property or a case that started inside the scope is over, too.
    const { property: open } = fiber;
    if (open !== property ? open.close() === $P : fiber.world !== world && open.endCase() === $P) {
      yield undefined;
    }
  }

  const target = outermostFailing(parent);
  if (target !== null) reach(fiber, target);
  if (fiber.target !== null && fiber.target !== s) {
    if (s.armed !== null) s.armed(false);
    if (error === null) $drop(value);
    throw CANCEL;
  }
  fiber.target = null;
  const cause =
    s.cause !== null
      ? s.cause
      : error === null
        ? null
        : error === CANCEL
          ? { kind: 1, panic: null }
          : { kind: 0, panic: error };
  if (s.armed !== null) s.armed(cause === null);
  if (cause === null) {
    const result = $ok(value);
    if (value !== undefined && value.h > 0) result.h = 1;
    return result;
  }
  fiber.failure = cause;
  if (error === null) $drop(value);
  return $ErrNil;
}

const located = ({ x: panic }) => {
  $locate(panic);
};

// Starting fibers (§10.1, §10.3, §10.4)

/** Gives `child` the context of `parent`, whose spawn `n` it is. */
const inherit = (child, ctx, streamOn, streamState, n) => {
  child.ctx = $dup(ctx);
  child.streamOn = streamOn;
  if (streamOn) child.streamState = derive(streamState, n);
};

/** `fiber::spawn`: a new fiber in `s` that calls `f`. */
export const spawn = (s, f) => {
  checkMade(s);
  if (s.ended) throw new $Panic("spawn into a scope that has ended", $unknown);
  $room();
  const parent = running;
  const child = new Fiber($dup(f), null, s, parent.run);
  const cell = new Joinable();
  // The scheduler's use is not counted: a cell at zero gets no value.
  child.cell = cell;
  const n = parent.streamOn ? ++parent.spawns : 0;
  inherit(child, parent.ctx, parent.streamOn, parent.streamState, n);
  const target = outermostFailing(s);
  if (target !== null) child.target = target;
  adopt(s, child);
  if (parent.world !== null) parent.world.join(child);
  ready(child);
  return cell;
};

/** Starts a fiber that nobody waits for, with a scope of its own. */
const detach = (run, world, f, args, ctx, streamOn, streamState, n) => {
  const home = new Scope(null, null);
  const child = new Fiber(f, args, home, run);
  home.owner = child;
  home.run = run;
  inherit(child, ctx, streamOn, streamState, n);
  run.detached.add(home);
  if (world !== null) world.join(child);
  ready(child);
};

/** `fiber::spawn_detached`. */
export const spawnDetached = (f) => {
  $room();
  const { run, world, ctx, streamOn, streamState } = running;
  const n = streamOn ? ++running.spawns : 0;
  detach(run, world, $dup(f), null, ctx, streamOn, streamState, n);
};

/**
 * `f` as a JS function for foreign code. Each call starts a detached fiber
 * that calls `f` and returns undefined, and after the program's end a call
 * does nothing (D-2268, D-2272). `convert` has an element per parameter of `f`: a
 * function that makes a Cheby value of what foreign code passes, or null
 * where that is one already. Passing `f` is a capture of the running fiber's
 * context (D-2269). A function that a case of a property passed starts fibers
 * of that case, and does nothing once the case has ended.
 */
export const $callback = (f, convert) => {
  const fiber = running;
  const { run, world, streamOn } = fiber;
  const ctx = $dup(fiber.ctx);
  const state = streamOn ? derive(fiber.streamState, ++fiber.spawns) : 0n;
  let calls = 0;
  $dup(f);
  return (...given) => {
    if (run.ended || (world !== null && world.closed)) return;
    const args = convert.map((into, i) => (into === null ? given[i] : into(given[i])));
    calls++;
    detach(run, world, $dup(f), args, ctx, streamOn, state, calls);
  };
};

/** `fiber::join` (D-668). */
export const join = (cell) =>
  $world.current === null ? joinNow(cell) : decide("fiber::join", cell, () => joinNow(cell));
const joinNow = (cell) => {
  if (cell.state === 0) {
    const w = current();
    w.op = "fiber::join";
    w.x = cell;
    w.finish = joined;
    const waiters = cell.waiters === null ? new Queue() : cell.waiters;
    cell.waiters = waiters;
    enqueue(waiters, w);
    return $P;
  }
  return joined({ x: cell });
};
const joined = ({ x: cell }) => {
  if (cell.state === 1) return $dup(cell.value);
  checkChain();
  throw new $Panic("joined fiber failed", $unknown);
};

/** `fiber::yield_now`: lets every fiber that can run now go first (D-1102). */
export const yieldNow = () => {
  checkCancel();
  return $world.current === null ? stepBack(yielded) : $world.current.yieldTurn();
};
const yielded = () => {
  checkCancel();
  return undefined;
};

// Seeded streams (D-1048, D-1567)

const MASK = 0xffff_ffff_ffff_ffffn;

const mix = (z) => {
  let x = ((z ^ (z >> 30n)) * 0xbf58_476d_1ce4_e5b9n) & MASK;
  x = ((x ^ (x >> 27n)) * 0x94d0_49bb_1331_11ebn) & MASK;
  return x ^ (x >> 31n);
};

/** The state that spawn or capture `n` of a fiber with `state` starts from. */
export const derive = (state, n) => mix((state + BigInt(n) * 0xd1b5_4a32_d192_ed03n) & MASK);

/** Whether the running fiber has a seeded stream, and its state. */
export const streamOn = () => running.streamOn;
export const streamState = () => running.streamState;

/** Moves the stream on. Its spawns are counted from the new state. */
export const setStream = (state) => {
  running.streamState = state;
  running.spawns = 0;
};

/** Puts the stream `state`, or none, in front of the one the fiber has. */
export const pushStream = (on, state) => {
  const { streamOn, streamState, spawns, outer } = running;
  running.outer = { streamOn, streamState, spawns, outer };
  running.streamOn = on;
  running.streamState = state;
  running.spawns = 0;
};

/** Goes back to the stream before the last `pushStream`. */
export const popStream = () => {
  const { streamOn, streamState, spawns, outer } = running.outer;
  running.streamOn = streamOn;
  running.streamState = streamState;
  running.spawns = spawns;
  running.outer = outer;
};

// Time

/**
 * The milliseconds of a span, 0 or less when it has passed, and Infinity for
 * more than 2⁶³ − 1 nanoseconds, which arms no timer (D-891).
 */
export const span = (seconds, nanoseconds) => {
  if (seconds > 9_223_372_036 || (seconds === 9_223_372_036 && nanoseconds > 854_775_807)) {
    return Infinity;
  }
  return seconds * 1000 + nanoseconds / 1e6;
};

/**
 * The timers, as a binary heap by the time they are due and then by their
 * age, so that they go off in the order of their times however the host
 * rounds. One timer of the host stands for the first of them.
 */
const timers = [];
let age = 0;
let hostTimer = null;
let hostDue = Infinity;

/** The longest span that the host's `setTimeout` takes. */
const LONGEST = 2_147_483_647;

const isSooner = (a, b) => a.due < b.due || (a.due === b.due && a.age < b.age);

const place = (timer, i) => {
  timers[i] = timer;
  timer.i = i;
};

const siftUp = (timer, from) => {
  let i = from;
  while (i > 0) {
    const up = (i - 1) >> 1;
    if (!isSooner(timer, timers[up])) break;
    place(timers[up], i);
    i = up;
  }
  place(timer, i);
};

const siftDown = (timer, from) => {
  let i = from;
  for (;;) {
    let down = 2 * i + 1;
    if (down >= timers.length) break;
    if (down + 1 < timers.length && isSooner(timers[down + 1], timers[down])) down++;
    if (!isSooner(timers[down], timer)) break;
    place(timers[down], i);
    i = down;
  }
  place(timer, i);
};

/**
 * Calls `f(x)` between fibers once `ms` milliseconds of the host's time have
 * passed. A case of a property has its own time and its own `arm`.
 */
export const after = (ms, f, x) => {
  const timer = { due: performance.now() + ms, age: age++, f, x, i: 0, world: null };
  timers.push(timer);
  siftUp(timer, timers.length - 1);
  // The driver sets the host's timer when it stops, once for many of ours.
  if (!driving) setHostTimer();
  return timer;
};

/** Forgets a timer of `after`. Null, and one that went off, are nothing. */
export const stopTimer = (timer) => {
  if (timer === null) return;
  if (timer.world !== null) {
    timer.world.disarm(timer);
    return;
  }
  const { i } = timer;
  if (i < 0) return;
  timer.i = -1;
  const last = timers.pop();
  if (last !== timer) {
    if (i > 0 && isSooner(last, timers[(i - 1) >> 1])) siftUp(last, i);
    else siftDown(last, i);
  }
  if (!driving) setHostTimer();
};

/**
 * Sets the host's timer for the first of ours. One that goes off too early
 * sets the next one, so it may stay when its timer was stopped. When none is
 * left it goes, since it would hide that the program waits for nothing.
 */
const setHostTimer = () => {
  const due = timers.length === 0 ? Infinity : timers[0].due;
  if (hostTimer === null ? due === Infinity : due >= hostDue && due !== Infinity) return;
  if (hostTimer !== null) clearTimeout(hostTimer);
  hostTimer = null;
  hostDue = due;
  if (due === Infinity) return;
  const ms = Math.ceil(due - performance.now());
  hostTimer = setTimeout(goOff, Math.min(Math.max(ms, 0), LONGEST));
};

const goOff = () => {
  hostTimer = null;
  const now = performance.now();
  while (timers.length > 0 && timers[0].due <= now) {
    const timer = timers[0];
    stopTimer(timer);
    timer.f(timer.x);
  }
  if (timers.length > 0 && hostTimer === null) setHostTimer();
};

/** `time::sleep` (D-682). */
export const sleep = (seconds, nanoseconds) =>
  $world.current === null ? sleepNow(seconds, nanoseconds) : $world.current.sleep(seconds, nanoseconds);
const sleepNow = (seconds, nanoseconds) => {
  const ms = span(seconds, nanoseconds);
  if (ms <= 0) return undefined;
  $room();
  const w = current();
  w.op = "time::sleep";
  if (ms !== Infinity) w.timer = after(ms, wake, w);
  return $P;
};

// Promises and foreign errors

/**
 * The panic for what foreign code threw (D-2267): `name` is the function's
 * export and `location` its declaration. What the runtime itself threw
 * through foreign code goes on as it is.
 */
export const $foreign = (e, name, location) => {
  if (e instanceof $Panic || e instanceof $Cancel || e instanceof $Exit) return e;
  if ($isStackOverflow(e)) return $overflow(e);
  return new $Panic(`foreign function \`${name}\` failed: ${messageOf(e)}`, location);
};

const messageOf = (e) => {
  try {
    const text = typeof e === "object" && e !== null && "message" in e ? e.message : e;
    return String(text).toWellFormed();
  } catch {
    return "a value that has no text";
  }
};

/**
 * Waits for what a package's `@async` function returned (D-188). A rejection
 * is the panic of `$foreign`. A cancelled fiber waits no longer, and nothing
 * tells the `Promise`.
 */
export const $await = (promise, name, location) => {
  // Constant evaluation runs no fiber, and its host wants the value at once
  // (D-2459).
  if (running === null) {
    Promise.resolve(promise).catch(() => {});
    throw new $Panic(`${name} waits for the host, and a constant cannot wait on this host`, location);
  }
  const w = current();
  Promise.resolve(promise).then(
    (value) => wake(w, value),
    (e) => wakeThrow(w, $foreign(e, name, location)),
  );
  return inTurn(park(null, name));
};

// Runs: the program, or one test

/**
 * Calls `main` as a root fiber, and gives a `Promise` of how the run ended:
 *
 * - `{ kind: "value", value }`: `main` returned.
 * - `{ kind: "panic", panic }`: it panicked. Nothing was printed.
 * - `{ kind: "exit", status }`: `process::exit`, or a failed write.
 * - `{ kind: "deadlock", report }`: every fiber is blocked (D-2271).
 * - `{ kind: "cancelled", report }`: a test whose root was cancelled, by a
 *   deadlock with its report, or by `cancelRun` with null.
 * - `{ kind: "broken", error }`: an error in the runtime, or a throw of a
 *   foreign drop function. The state is not to be trusted any more.
 *
 * Every other fiber of the run stops then, without unwinding. Runs come one
 * after the other. With `isTest` a deadlock cancels the root's scope, so that
 * the test unwinds (D-857, D-2262). `session` is what the test's properties
 * read and write, or null (std/property.mjs).
 */
export const startRun = (main, isTest = false, session = null) => {
  if (active !== null) throw new Error("a Cheby program is already running");
  const { promise, resolve } = Promise.withResolvers();
  const home = new Scope(null, null);
  const detached = new Set();
  const run = {
    root: null,
    home,
    detached,
    ended: false,
    report: null,
    isTest,
    resolve,
    session,
    /** How many properties started, and whether one is under way (D-1964). */
    properties: 0,
    inProperty: false,
  };
  const root = new Fiber(main, null, home, run);
  run.root = root;
  home.run = run;
  home.owner = root;
  active = run;
  if (!$isBrowser) globalThis.process.on("beforeExit", idle);
  ready(root);
  return promise;
};

/** The run that is under way, or null. */
let active = null;

/** Functions that stop what kernels started, such as children (D-1917). */
const atEnd = new Set();

/** Calls `f` when the run ends. The result takes that back. */
export const onEnd = (f) => {
  atEnd.add(f);
  return () => atEnd.delete(f);
};

const endRun = (run, outcome) => {
  if (run.ended) return;
  run.ended = true;
  active = null;
  if (!$isBrowser) globalThis.process.off("beforeExit", idle);
  // No fiber runs again, so what they wait for is given up, and nothing
  // keeps the host alive.
  for (const { w } of waiting(run)) {
    const { cancel } = w;
    w.state = DEAD;
    if (cancel !== null) cancel();
  }
  while (timers.length > 0) stopTimer(timers[0]);
  for (const f of atEnd) f();
  atEnd.clear();
  run.resolve(outcome);
};

/** The runtime itself failed. */
const broken = (run, error) => {
  endRun(run, { kind: "broken", error });
};

/** Cancels the root's scope of the run that is under way, if there is one. */
export const cancelRun = (report = null) => {
  if (active === null) return;
  active.report = report;
  cancel(active.home);
};

/** The fibers of `run` whose wait nobody has won, also when it was cancelled. */
const waiting = (run) => {
  const found = [];
  const look = (fiber) => {
    const { w } = fiber;
    if (w !== null && (w.state === PARKED || w.state === CANCELLED)) found.push(fiber);
  };
  const scopes = [run.home, ...run.detached];
  for (const { owner } of scopes) look(owner);
  while (scopes.length > 0) {
    const s = scopes.pop();
    for (let fiber = s.first; fiber !== null; fiber = fiber.after) look(fiber);
    for (let inner = s.inner; inner !== null; inner = inner.after) scopes.push(inner);
  }
  return found;
};

/**
 * The host has nothing left to do, and the root has not ended: a deadlock
 * (D-2271). `report` is its text.
 */
const idle = () => {
  const run = active;
  if (run === null || head !== null || scheduled) return;
  const report = $deadlockReport(
    waiting(run).map(({ w }) => ({ op: w.op, at: w.at === undefined ? $unknown : w.at })),
  );
  if (run.isTest) cancelRun(report);
  else endRun(run, { kind: "deadlock", report });
  // Bun may run no microtask after `beforeExit` unless something waits.
  setTimeout(() => {}, 0);
};

// The level of checks of contracts (D-2575, D-2623): a check made inside a
// check makes none of its own. A contract reaches no effect (D-2534), so a
// check never waits, and one level serves every fiber: it is 0 whenever a
// fiber switches. A fiber that fails inside a check leaves it raised, so
// `fail` clears it.
let contractLevel = 0;

export const $contractEnter = () => {
  if (contractLevel >= 2) return false;
  contractLevel += 1;
  return true;
};

export const $contractExit = () => {
  contractLevel -= 1;
};

/** Clears the level, after a panic inside a check (D-2623). */
export const $contractReset = () => {
  contractLevel = 0;
};
