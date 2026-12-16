// One case of a property: which of its fibers acts, its clock, its choices and
// its end (§10.12, D-2263). Only std/property.mjs imports it, so a program
// without properties does not load it (D-2092). sched.mjs, the handles and the
// kernels reach it through the running fiber's `world` and through `$world`.
//
// One fiber of a case, a *member*, has the turn and acts. Every other one
// waits for something, or is *held*: it could run and waits for the turn. The
// turn moves at decision points only. On JS those are the calls that may
// suspend and the close of a scope, and the moment at which the acting fiber
// waits or ends (§12.3). The candidates and their order, the choices and the
// lines of the report are those of native (crates/cheby_runtime/src/sched/
// case.rs), so that a report differs only where the decision points do.

import { CaseNet } from "./casenet.mjs";
import { $builtin, $capture, $flushOut, $isCaptured, $writeErr } from "./host.mjs";
import { $setHashKey } from "./hash.mjs";
import { $deadlockReport, $locate, $panicReport, $unknown } from "./report.mjs";
import { $P, $Panic, $room, $T2, $world } from "./rt.mjs";
import {
  $at,
  after,
  cancel,
  CANCEL,
  checkCancel,
  current,
  hold,
  IN_TURN,
  moveTo,
  outermostFailing,
  OUTSIDE,
  runSoon,
  self,
  stepBack,
  stopTimer,
  wake,
} from "./sched.mjs";

/** How many decisions a case may take (D-1805). */
const MOST_DECISIONS = 100_000;

// The modes of a case: how it reads its choices (D-1963)
export const GENERATE = 0;
export const LENIENT = 1;
export const STRICT = 2;

// The walk of a generated case (D-2046): SplitMix64

const SALT = 0x6a09_e667_f3bc_c908n;
const GOLDEN = 0x9e37_79b9_7f4a_7c15n;
const MASK = 0xffff_ffff_ffff_ffffn;

const mix = (z) => {
  let x = ((z ^ (z >> 30n)) * 0xbf58_476d_1ce4_e5b9n) & MASK;
  x = ((x ^ (x >> 27n)) * 0x94d0_49bb_1331_11ebn) & MASK;
  return x ^ (x >> 31n);
};

// Time

const BILLION = 1_000_000_000n;
/** The longest span that a timer measures (D-891). */
const LONGEST = 2n ** 63n - 1n;
/** The wall clock when a case begins: 2000-01-01T00:00:00Z (D-1836). */
const ORIGIN = 946_684_800;

/** A span as std gives it, in nanoseconds. */
export const nanos = (seconds, nanoseconds) => BigInt(seconds) * BILLION + BigInt(nanoseconds);

// Members

/** What a member does: it waits, it is held, it acts, or it waits inside its turn. */
const WAITS = 0;
const HELD = 1;
const ACTS = 2;
const WAITS_IN_TURN = 3;

class Member {
  constructor(fiber, number, spawnedAt) {
    this.fiber = fiber;
    /** 1 for the body's fiber, and then 2, 3 and on in the order of the spawns. */
    this.number = number;
    this.spawnedAt = spawnedAt;
    /** Whether a line of the report has named it. */
    this.isNamed = false;
    this.phase = WAITS;
    /** Whether it waits for the system. */
    this.isOutside = false;
  }
}

/** It has the turn while the case itself fires timers or cancels fibers. */
const RESERVED = new Member(null, 0, null);

/**
 * The name that a function of std gave to the decisions of `fiber`, or null
 * (D-2085, D-2198): `{ op, place, isOpeners }`, the last for a name that is
 * only for the fiber that opened the scope.
 */
const labelOf = (fiber) => {
  const { scope, home } = fiber;
  if (scope !== home) return scope.label;
  const { label } = home;
  return label === null || label.isOpeners ? null : label;
};

/** The functions of std::log, by the codes of std/log.cheby. */
const LOG_CALLS = ["info", "debug", "warn", "error"]
  .flatMap((level) => ["", "_with", "_lazy", "_with_lazy"].map((form) => `log::${level}${form}`))
  .concat("log::capture");

const placeNow = () => ($at.l === undefined ? $unknown : $at.l);

const ignore = () => {};

export class Case {
  /**
   * A case whose body the running fiber is about to run. `prefix` holds the
   * choices of the world to replay, and `stream` the state that seeds those of
   * a generated case.
   */
  constructor(mode, prefix, stream, { renders, keepsOutput, races, faults }) {
    this.mode = mode;
    this.prefix = prefix;
    this.renders = renders;
    this.races = races;
    /** Whether the network draws its faults (D-2220). */
    this.faults = faults;

    // The choices
    this.record = [];
    this.cursor = 0;
    this.walk = mode === GENERATE ? mix(stream ^ SALT) : 0n;
    this.decisions = 0;
    this.isOverrun = false;
    /** The world lines of the report, each with its line ending (D-2029). */
    this.lines = [];

    // The turns
    this.body = new Member(self(), 1, null);
    this.body.phase = ACTS;
    this.members = [this.body];
    this.spawned = 1;
    this.acting = this.body;
    this.lastActor = null;
    /** How many members are held, and how many wait for the system. */
    this.held = 0;
    this.outside = 0;
    /** The scope whose body is the case's body (D-2039). */
    this.scope = null;
    /** The fiber whose draw is under way: no other one acts until it ends (D-2054). */
    this.drawer = null;

    // The end
    /** Whether choices are made. After an ending the first fiber acts each time. */
    this.isControlled = true;
    /** The first ending, `{ text, stack }`, or null (D-2049). */
    this.ending = null;
    /** One that came while the body unwound from a panic (D-2070). */
    this.pending = null;
    this.isUnwinding = false;
    this.hasFailed = false;
    /** How the body ended: "", "returned", "failed" or "skipped" (D-2090). */
    this.told = "";
    this.printsPanics = false;
    this.hasCancelledDetached = false;
    /** The wait of the body's fiber for the last member. */
    this.finisher = null;
    this.closed = false;
    /** The host's stack of the body's last panic, for the backtrace (D-2053). */
    this.stack = null;
    /** The panics of the lists of `run_parallel`, for the same (D-2199). */
    this.listPanics = [];

    // Time
    this.now = 0n;
    /** The timers, the first to go off first. */
    this.timers = [];
    this.age = 0;
    /** The real time for which nobody acted, in milliseconds (D-2031, D-2069). */
    this.idle = 0;
    this.idleSince = null;
    this.idleAtMove = 0;
    this.realTimer = null;

    // What belongs to it
    /** What its draws made (std/property.mjs). */
    this.draws = null;
    this.net = new CaseNet(this);
    /** Its children and its temporary directory, or null (std/process.mjs, std/file.mjs). */
    this.children = null;
    this.temporary = null;
    /** Whether its output is dropped: only under a host that captures output. */
    this.isSilent = $isCaptured() && !keepsOutput;
    this.restoreOutput = null;
    this.hashKey = null;
    this.outerHashKey = null;
    moveTo(this, this.body);
  }

  // The scheduler calls these when the code that runs enters and leaves the case.

  enter() {
    if (this.isSilent) this.restoreOutput = $capture(ignore, ignore);
    if (this.hashKey !== null) this.outerHashKey = $setHashKey(this.hashKey);
  }

  leave() {
    if (this.restoreOutput !== null) this.restoreOutput();
    this.restoreOutput = null;
    if (this.outerHashKey !== null) $setHashKey(this.outerHashKey);
    this.outerHashKey = null;
  }

  /** Makes `key` the key of the case's hashes (D-1815). */
  setHashKey(key) {
    const before = $setHashKey(key);
    this.hashKey = key;
    if (this.outerHashKey === null) this.outerHashKey = before;
  }

  /** Panics when `handle` was made outside the case (D-1840, D-2055). */
  check(handle) {
    if (handle.made === this || handle.made === undefined) return;
    throw new $Panic(`a ${handle.$name} from outside the case was used inside it`, placeNow());
  }

  // Choices

  /**
   * A choice among `candidates`, recorded when there are two or more (D-2037).
   * It is 0 once the case is not controlled any more.
   */
  choose(candidates) {
    if (!this.isControlled || candidates < 2) return 0;
    const last = candidates - 1;
    let choice;
    if (this.mode === GENERATE) {
      choice = this.draw() % 4n !== 0n ? 0 : Number(this.draw() % BigInt(candidates));
    } else {
      const read = this.prefix[this.cursor++] ?? 0;
      if (read > last && this.mode === STRICT) this.isOverrun = true;
      choice = Math.min(read, last);
    }
    this.record.push(choice);
    return choice;
  }

  draw() {
    this.walk = (this.walk + GOLDEN) & MASK;
    return mix(this.walk);
  }

  /** `choose` for a decision, which counts. It is -1 when the case ended by the limit. */
  count(candidates) {
    if (!this.isControlled) return 0;
    if (++this.decisions <= MOST_DECISIONS) return this.choose(candidates);
    const text = `case did not finish in ${MOST_DECISIONS} decisions`;
    return this.endWith(text, null) ? -1 : 0;
  }

  /** The line of a choice at the running fiber's call of `op`. */
  note(op, line) {
    if (!this.renders) return;
    const label = labelOf(self());
    this.lines.push(label === null ? line(op, placeNow()) : line(label.op, label.place));
  }

  /** A choice of the network, with its line when it is not 0 (D-2224). */
  chooseForNet(candidates, op, line) {
    if (candidates < 2) return 0;
    this.look();
    const choice = this.choose(candidates);
    if (choice !== 0) this.note(op, (name, place) => line(choice, name, place));
    return choice;
  }

  /**
   * The choice of a select among the arms `ready`, which are indices into the
   * `arms` arms in the order in which they were added (D-2044, D-2075).
   */
  chooseArm(ready, arms) {
    this.look();
    const choice = this.choose(ready.length);
    if (choice !== 0) {
      const arm = ready[choice] + 1;
      this.note("", (_, place) => `  select at ${place}: arm ${arm} of ${arms}\n`);
    }
    return choice;
  }

  // Decision points

  /**
   * A kernel that may wait: `run` does what it does, at once or when the turn
   * comes back. `handle` is the handle it works on, or null.
   */
  decide(op, handle, run) {
    return this.decideAlways(op, handle, () => {
      checkCancel();
      return run();
    });
  }

  /** `decide` for a kernel that also a cancelled fiber runs to its end. */
  decideAlways(op, handle, run) {
    if (handle !== null) this.check(handle);
    $room();
    const to = this.pick(op, false);
    if (to === null) return run();
    this.give(to);
    return stepBack(run);
  }

  /**
   * A kernel that looks at the world and cannot wait, such as a read of the
   * clock: no other fiber may go first, but it counts, so that a loop that
   * only looks ends with the case (D-1805).
   */
  glance() {
    if (self().member === this.acting && this.count(1) < 0) this.cancelAll();
    checkCancel();
  }

  /** `fiber::yield_now`: every fiber that can act comes before the running one. */
  yieldTurn() {
    const { member } = self();
    if (member === null || this.acting !== member) {
      checkCancel();
      return undefined;
    }
    const to = this.pick("fiber::yield_now", true);
    if (to !== null) this.give(to);
    // Alone the fiber suspends too: a timeout around the case, which is the
    // host's, takes effect only there (D-232).
    return stepBack(checkCancel);
  }

  /** Whether the close of `scope` is a decision point: not that of the case's own. */
  decidesAtClose(scope) {
    return scope.made === this && scope !== this.scope;
  }

  /** A decision of runtime code. The caller yields when it is true. */
  pause(op) {
    const to = this.pick(op, false);
    if (to === null) return false;
    this.give(to);
    stepBack(null);
    return true;
  }

  /** The held member that acts in place of the running one, or null. */
  pick(op, isYield) {
    const me = self().member;
    if (me === null || this.acting !== me) return null;
    const isAlone = this.drawer === me.fiber;
    for (;;) {
      this.look();
      const held = isAlone ? 0 : this.held;
      const races = !isAlone && this.canRace();
      const choice = this.count(1 + held + (races ? 1 : 0));
      if (choice < 0) {
        this.cancelAll();
        return null;
      }
      if (races && choice === held + 1) {
        const label = labelOf(me.fiber);
        this.fireEarly(label === null ? placeNow() : label.place, "");
        continue;
      }
      // At a yield the running fiber is the last candidate, and else the first.
      const n = isYield ? choice : choice - 1;
      const to = n < 0 || n >= held ? null : this.nth(n, null);
      if (choice !== 0) {
        const acts = this.acts(to === null ? me : to);
        this.note(op, (name, place) => `  switch at ${place} in ${name}: ${acts}\n`);
      }
      return to;
    }
  }

  /** The held member `n`, `first` before the others, if it is held. */
  nth(n, first) {
    const isFirst = first !== null && first.phase === HELD;
    if (isFirst && n === 0) return first;
    let left = isFirst ? n - 1 : n;
    for (const member of this.members) {
      if (member.phase !== HELD || (isFirst && member === first)) continue;
      if (left-- === 0) return member;
    }
    throw new Error("a case chose a fiber that it does not hold");
  }

  /** Gives the turn to `member`, which is held. */
  give(member) {
    member.phase = ACTS;
    this.acting = member;
    this.held--;
    runSoon(member.fiber);
  }

  /**
   * Names the innermost scope of the running fiber. `place` is null for that
   * of its call into std. A name that is not only for the opener shows in the
   * lines of a rendered report alone.
   */
  nameScope(op, place, isOpeners) {
    if (!this.renders && !isOpeners) return;
    self().scope.label = { op, place: place === null ? placeNow() : place, isOpeners };
  }

  /** The operation `own` of std::channel, or the call of std::log it is for (D-2091). */
  nameOfCall(caller, own) {
    return LOG_CALLS[caller - 1] ?? own;
  }

  // What the scheduler tells

  /** Whether the case holds `fiber`, which can run from now on. */
  holds(fiber) {
    const { member } = fiber;
    if (member.isOutside) {
      member.isOutside = false;
      this.outside--;
    }
    if (this.acting === member) {
      member.phase = ACTS;
      return false;
    }
    if (this.acting === null) {
      // Nobody acts: the first fiber that can does, with no choice (D-2044).
      member.phase = ACTS;
      this.acting = member;
      this.stopIdling();
      return false;
    }
    if (member.phase !== HELD) this.held++;
    member.phase = HELD;
    return true;
  }

  /** The running fiber has started the fiber `child` (D-2040). */
  join(child) {
    const spawner = self();
    let place = $unknown;
    if (this.renders && spawner !== null) {
      const label = labelOf(spawner);
      place = label === null ? placeNow() : label.place;
    }
    const member = new Member(child, ++this.spawned, place);
    child.world = this;
    child.member = member;
    this.members.push(member);
    if (child.home.parent === null && this.hasCancelledDetached) cancel(child.home);
    const { acting } = this;
    if (spawner === null && acting !== null && acting.phase === WAITS_IN_TURN) {
      // Foreign code called a function of the case while a fiber waits for
      // foreign code. That may wait for this call, so the turn goes on.
      acting.phase = WAITS;
      acting.isOutside = true;
      this.outside++;
      this.acting = null;
    }
  }

  /** `fiber` has begun to wait. */
  parked(fiber) {
    const { member } = fiber;
    if (this.acting !== member) return;
    if (fiber.w.kind === IN_TURN) {
      member.phase = WAITS_IN_TURN;
      return;
    }
    member.phase = WAITS;
    if (fiber.w.kind === OUTSIDE) {
      member.isOutside = true;
      this.outside++;
    }
    this.pass(fiber.w, null);
  }

  /** `fiber` has ended. */
  ended(fiber) {
    const { member } = fiber;
    if (this.drawer === fiber) this.drawer = null;
    this.members.splice(this.members.indexOf(member), 1);
    if (this.acting === member) this.pass(null, member);
    if (this.members.length === 0 && this.finisher !== null) wake(this.finisher, undefined);
  }

  /** A scope of `fiber`, or the fiber's end, has caught `panic`. */
  panicked(fiber, panic) {
    const isBody = fiber === this.body.fiber;
    if (isBody) this.isUnwinding = true;
    if (panic.stack === null || this.ending !== null) return;
    const isSame = (kept) => kept.message === panic.message && kept.location === panic.location;
    const kept = this.listPanics.find(isSame);
    if (isBody) {
      // The body raises a list's panic again (D-2199).
      if (kept !== undefined) panic.stack = kept.stack;
      this.stack = panic.stack;
    } else if (fiber.home.label !== null && fiber.home.label.isOpeners) {
      if (kept === undefined) this.listPanics.push(panic);
      else kept.stack = panic.stack;
    }
  }

  /** The body's fiber has closed `scope` while it unwound (D-2070, D-2102). */
  unwound(fiber, scope) {
    if (fiber !== this.body.fiber || this.scope === null) return;
    const isFailing = this.isFailing();
    if (isFailing) this.cancelDetached();
    const { pending, isUnwinding } = this;
    this.pending = null;
    this.isUnwinding = false;
    if (scope === this.scope) {
      if (isUnwinding) this.hasFailed = true;
    } else if (pending !== null) {
      if (isFailing) {
        this.drainFailing();
      } else if (this.endWith(pending.text, pending.stack)) {
        this.stack = null;
        this.cancelAll();
      }
    }
  }

  // The turn goes on

  /** The acting fiber waits with the wait `w`, or `ended` is its member. */
  pass(w, ended) {
    for (;;) {
      this.look();
      if (this.acting !== RESERVED) this.lastActor = this.acting;
      const { held } = this;
      if (held === 0) {
        this.goOnIdle();
        return;
      }
      const races = this.canRace();
      const choice = this.count(held + (races ? 1 : 0));
      if (choice < 0) {
        this.afterEnding();
        return;
      }
      if (races && choice === held) {
        this.acting = RESERVED;
        if (w === null) this.fireEarly(`the end of fiber ${ended.number}`, this.name(ended));
        else this.fireEarly(this.siteOf(w).place, "");
        continue;
      }
      const to = this.nth(choice, this.lastActor);
      this.give(to);
      if (choice !== 0 && this.renders) {
        let where;
        if (w === null) {
          where = `the end of fiber ${ended.number}`;
          ended.isNamed = true;
        } else {
          const { op, place } = this.siteOf(w);
          where = `${place} in ${op}`;
        }
        this.lines.push(`  switch at ${where}: ${this.acts(to)}\n`);
      }
      return;
    }
  }

  /** Where the fiber of the wait `w` waits, for a line of the report. */
  siteOf(w) {
    return labelOf(w.fiber) ?? { op: w.op, place: w.at === undefined ? $unknown : w.at };
  }

  /**
   * No member can act: the case fires its next timers, waits for them in real
   * time while a member waits for the system, or is deadlocked.
   */
  goOnIdle() {
    while (this.isControlled && this.timers.length > 0) {
      const [first] = this.timers;
      if (this.outside > 0) {
        const waited = this.idle - Math.max(first.armedAt, this.idleAtMove);
        const left = Number(first.due - this.now) / 1e6 - waited;
        if (left > 0) {
          this.beginIdling();
          this.realTimer = after(left, realTimerFires, this);
          return;
        }
      }
      this.acting = RESERVED;
      this.fire(this.takeDue());
      if (this.turnAfterTimers()) return;
    }
    if (this.isControlled && this.outside === 0 && this.members.length > 0) {
      if (this.endWith(this.deadlock(), null)) {
        this.afterEnding(true);
        return;
      }
    }
    this.beginIdling();
  }

  /** The turn goes to a fiber that the timers woke (D-2079). False when they woke none. */
  turnAfterTimers() {
    this.look();
    const { held } = this;
    if (held === 0) return false;
    if (held === 1) {
      this.giveToFirst();
      return true;
    }
    const choice = this.count(held);
    if (choice < 0) {
      this.afterEnding();
      return true;
    }
    const to = this.nth(choice, this.lastActor);
    this.give(to);
    if (choice !== 0 && this.renders) {
      // Its wait is still there, since it has not run yet.
      const { place } = this.siteOf(to.fiber.w);
      this.lines.push(`  switch after the timers at ${place}: ${this.acts(to)}\n`);
    }
    return true;
  }

  /** The first held member gets the turn, or nobody. */
  giveToFirst() {
    if (this.held > 0) this.give(this.nth(0, null));
    else this.acting = null;
  }

  beginIdling() {
    this.acting = null;
    if (this.idleSince === null) this.idleSince = performance.now();
  }

  stopIdling() {
    if (this.idleSince !== null) this.idle += performance.now() - this.idleSince;
    this.idleSince = null;
    stopTimer(this.realTimer);
    this.realTimer = null;
  }

  // Timers

  /**
   * Calls `f(x)` when the case's clock has gone on by a span, given as std
   * gives it. Null when it never does: the span is not above zero, or too long.
   * `op` is the operation, for a line of the report.
   */
  arm(seconds, nanoseconds, f, x, op) {
    const span = nanos(seconds, nanoseconds);
    if (span <= 0n || span > LONGEST) return null;
    const timer = {
      world: this,
      due: this.now + span,
      age: this.age++,
      f,
      x,
      op,
      armedAt: this.idle,
      isArmed: true,
    };
    const { timers } = this;
    let i = timers.length;
    while (i > 0 && timers[i - 1].due > timer.due) i--;
    timers.splice(i, 0, timer);
    return timer;
  }

  /** `stopTimer` of sched.mjs. */
  disarm(timer) {
    if (!timer.isArmed) return;
    timer.isArmed = false;
    this.timers.splice(this.timers.indexOf(timer), 1);
  }

  /** Moves the clock to the first timer, and takes every one that is due then. */
  takeDue() {
    const { timers } = this;
    const { due } = timers[0];
    let n = 1;
    while (n < timers.length && timers[n].due === due) n++;
    const taken = timers.splice(0, n);
    for (const timer of taken) timer.isArmed = false;
    this.now = due;
    this.stopIdling();
    this.idleAtMove = this.idle;
    return taken;
  }

  fire(timers) {
    for (const { f, x } of timers) f(x);
  }

  /** Whether "fire the next timers now" is a candidate (`with_timer_races`, D-2045). */
  canRace() {
    return this.races && this.isControlled && this.timers.length > 0;
  }

  /** Fires the next timers early. `first` follows the place in the first line. */
  fireEarly(place, first) {
    const taken = this.takeDue();
    if (this.renders) {
      for (const [i, { op }] of taken.entries()) {
        const spawned = i === 0 ? first : "";
        this.lines.push(`  timer of ${op} fired early at ${place}${spawned}\n`);
      }
    }
    this.fire(taken);
  }

  /** `time::sleep` (D-682). */
  sleep(seconds, nanoseconds) {
    return this.decide("time::sleep", null, () => {
      if (nanos(seconds, nanoseconds) <= 0n) return undefined;
      const w = current();
      w.op = "time::sleep";
      w.timer = this.arm(seconds, nanoseconds, wake, w, w.op);
      return $P;
    });
  }

  /** The clock as whole seconds and nanoseconds: of the wall, and the monotonic one. */
  wall() {
    const { f0: seconds, f1: rest } = this.monotonic();
    return new $T2(ORIGIN + seconds, rest);
  }

  monotonic() {
    this.glance();
    return new $T2(Number(this.now / BILLION), Number(this.now % BILLION));
  }

  // The end (D-2049, D-2050)

  /** Whether the case's scope, or one around it, has failed or is cancelled. */
  isFailing() {
    return this.scope !== null && outermostFailing(this.scope) !== null;
  }

  /** Before each choice: a case that is cancelled from outside makes none (D-2058). */
  look() {
    if (!this.isFailing()) return;
    this.cancelDetached();
    this.drainFailing();
  }

  drainFailing() {
    this.printsPanics = true;
    this.isControlled = false;
  }

  /**
   * Makes `text` the case's ending, unless it has one or is over. While the
   * body unwinds from a panic it is kept: the panic may end the body first.
   * Whether it is the ending now: the caller then cancels the case's fibers.
   */
  endWith(text, stack) {
    if (this.ending !== null || this.hasFailed || !this.isControlled) return false;
    if (this.isUnwinding) {
      this.pending ??= { text, stack };
      return false;
    }
    this.ending = this.pending ?? { text, stack };
    this.pending = null;
    this.isControlled = false;
    return true;
  }

  /** Cancels every fiber of the case after its ending. */
  cancelAll() {
    if (this.scope !== null) cancel(this.scope);
    this.cancelDetached();
  }

  /** Cancels the fibers that no scope of the case reaches. */
  cancelDetached() {
    if (this.hasCancelledDetached) return;
    this.hasCancelledDetached = true;
    for (const { fiber } of [...this.members]) {
      // The body's fiber may be detached, too, and goes on after the case.
      if (fiber.home.parent === null && fiber !== this.body.fiber) cancel(fiber.home);
    }
  }

  /**
   * After an ending that came while nobody acted: the fibers are cancelled
   * while the turn is reserved, so that the order in which they wake does not
   * show. A deadlock is taken back when the case is being cancelled already.
   */
  afterEnding(isDeadlock = false) {
    this.acting = RESERVED;
    if (this.isFailing()) {
      this.cancelDetached();
      if (isDeadlock) {
        this.ending = null;
        this.printsPanics = true;
      }
    } else {
      this.cancelAll();
    }
    this.giveToFirst();
  }

  /** The text of a deadlock: where each member waits. */
  deadlock() {
    const blocked = this.members.map(({ fiber }) => {
      const label = labelOf(fiber);
      const { op, at } = fiber.w;
      if (label !== null && label.isOpeners) return { op: label.op, at: label.place };
      return { op, at: at === undefined ? $unknown : at };
    });
    return $deadlockReport(blocked).replace("fatal error: ", "").trimEnd();
  }

  /** `process::exit` fails the case (D-2056). */
  exit(status) {
    const code = status >= 0 && status <= 255 ? status : 255;
    if (this.endWith(`process::exit called with status ${code}`, null)) this.cancelAll();
    throw CANCEL;
  }

  /** A detached fiber panicked: the panic ends the case, or is printed (D-2028, D-2078). */
  detachedPanicked(panic) {
    this.look();
    const location = $locate(panic);
    if (!this.isControlled && this.showsPanics()) {
      this.leave();
      $flushOut();
      $writeErr($panicReport(panic));
      this.enter();
    } else if (this.endWith(`panicked at ${location}:\n${panic.message}`, panic.stack)) {
      this.cancelAll();
    }
    return true;
  }

  /** Whether no report would show a panic of a detached fiber now (D-2084, D-2090). */
  showsPanics() {
    if (!this.printsPanics || this.ending !== null || this.pending !== null) return false;
    if (this.told === "skipped") return true;
    return this.told !== "failed" && !this.hasFailed && !this.isUnwinding;
  }

  /**
   * Ends the case on the body's fiber, when its scope has closed: cancels
   * what still runs, waits for it and removes what the case made (D-2051).
   * The result is that of `then`, or `$P`.
   */
  finish(then) {
    this.isControlled = false;
    this.printsPanics = true;
    if (this.scope !== null) this.scope.encloses = null;
    this.scope = null;
    this.hasCancelledDetached = false;
    this.cancelDetached();
    moveTo(null, null);
    this.members.splice(this.members.indexOf(this.body), 1);
    if (this.acting === this.body) this.giveToFirst();
    if (this.members.length === 0) return this.clear(then);
    this.finisher = hold("property::check");
    this.finisher.finish = () => this.clear(then);
    return $P;
  }

  clear(then) {
    for (const timer of this.timers) timer.isArmed = false;
    this.timers = [];
    this.stopIdling();
    this.net.clear();
    return this.children === null ? this.close(then) : this.children.end(() => this.close(then));
  }

  close(then) {
    this.closed = true;
    if (this.temporary !== null) {
      try {
        $builtin("fs").rmSync(this.temporary, { recursive: true, force: true });
      } catch {
        // The host's own cleaning has to find it.
      }
    }
    return then();
  }

  // Names for the lines of the report (D-2029)

  acts(member) {
    return `fiber ${member.number} acts${this.name(member)}`;
  }

  /** Where `member` was spawned, the first time that a line names it. */
  name(member) {
    if (member.isNamed) return "";
    member.isNamed = true;
    return member === this.body ? "" : ` (spawned at ${member.spawnedAt})`;
  }
}

/** A case waited in real time as long as its first timer asks (D-2031). */
const realTimerFires = (world) => {
  world.realTimer = null;
  if (world.acting !== null || !world.isControlled || world.timers.length === 0) return;
  world.acting = RESERVED;
  world.fire(world.takeDue());
  if (!world.turnAfterTimers()) world.goOnIdle();
};
