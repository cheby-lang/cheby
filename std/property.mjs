// The kernels of std/property.cheby (D-2263): the property that a fiber runs,
// what the draws of its cases record, and the session of the test around it.
// The cases' fibers, clocks and endings are in runtime-js/case.mjs. The
// runner, the shrinker and the tokens are Cheby code.
//
// A test host gives the session to `startRun` of runtime-js/sched.mjs, an
// object that can go through JSON in both directions:
//
//     { seed, cases, name, entries: [{ index, property, token }] }
//
// The test adds to it what native's `Session::take` gives, so a field that is
// missing after the test means that nothing happened:
//
//     started    how many properties started, from 1
//     verdicts   [{ index, verdict, draws }], the verdict "passed", "failed"
//                or "unfollowable"
//     recorded   [{ property, token, draws, replaces, target }], with the
//                index of the entry or null, and "native", "js" or null

import { $compareText } from "../runtime-js/generic.mjs";
import { $HashKey, $high } from "../runtime-js/hash.mjs";
import { $listArray, $listOf } from "../runtime-js/list.mjs";
import { $P, $Panic, $T2 } from "../runtime-js/rt.mjs";
import { Case, GENERATE, LENIENT, STRICT } from "../runtime-js/case.mjs";
import { $contractReset, self } from "../runtime-js/sched.mjs";

/** How many choices the draws of a case may make (D-1805). */
const MOST_CHOICES = 10_000;

// The flags of `sys_case_begin`
const RENDERS = 1;
const KEEPS_OUTPUT = 2;
const RACES = 4;
const FAULTS = 8;

// The bits of `sys_case_end`
const SKIPPED = 1;
const OVERRUN = 2;
const TOO_LARGE = 4;
const UNREAD = 8;
const ENDED = 128;

// The notes of `sys_case_note` that are no choices
const OPEN_SPAN = -1;
const CLOSE_SPAN = -2;
const STEP = -3;

/** What the draws of one case made. */
class Draws {
  constructor(mode, prefix, stream, renders) {
    this.mode = mode;
    /** The record that it replays. */
    this.prefix = prefix;
    /** The state of its fresh streams. */
    this.stream = stream;
    this.renders = renders;
    /** The choices so far. The next one's index is also the place in `prefix`. */
    this.record = [];
    /** The closed spans, as pairs of indices into `record`, and the open ones' starts. */
    this.spans = [];
    this.open = [];
    /** The rendered draws, each as its line and as its value's debug text. */
    this.lines = [];
    this.values = [];
    this.labels = new Set();
    this.ticks = 0;
    /** Whether the open draw is a step of a machine that has read nothing (D-2206). */
    this.isStep = false;
    this.isSkipped = false;
    this.isOverrun = false;
    this.isTooLarge = false;
  }
}

/** A property under way on `fiber`. */
class Property {
  constructor(fiber) {
    this.fiber = fiber;
    /** What the case that ended last left. */
    this.last = null;
  }

  /**
   * Ends the open case, if there is one, and keeps what it left. `told` is how
   * the body ended, or "" when nobody knows. The result is `bits`, or `$P`.
   */
  endCase(told = "") {
    const { world } = this.fiber;
    if (world === null) return 0;
    const { draws, ending } = world;
    const isSkipped = draws.isSkipped || draws.isTooLarge;
    const isStrict = draws.mode === STRICT;
    const isUnread =
      isStrict &&
      (draws.record.length < draws.prefix.length ||
        world.prefix.slice(world.cursor).some((choice) => choice !== 0));
    const bits =
      (isSkipped ? SKIPPED : 0) |
      (draws.isOverrun || world.isOverrun ? OVERRUN : 0) |
      (draws.isTooLarge ? TOO_LARGE : 0) |
      (isUnread ? UNREAD : 0) |
      (ending === null ? 0 : ENDED);
    this.last = {
      draws,
      world: world.record,
      worldLines: world.lines.join(""),
      ending: ending === null ? "" : ending.text,
      stack: ending === null ? world.stack : ending.stack,
    };
    // A skip comes first, since a skipped case shows no failure (D-2090).
    world.told = told !== "" && isSkipped ? "skipped" : told;
    return world.finish(() => bits);
  }

  /** Ends the property, also while its fiber unwinds. The result may be `$P`. */
  close() {
    const { fiber } = this;
    fiber.property = null;
    fiber.run.inProperty = false;
    const { world } = fiber;
    return world === null ? undefined : world.finish(() => undefined);
  }
}

// The property and the session

const DEFAULT_CASES = 100;

export const sys_property_start = () => {
  const fiber = self();
  const { run, world } = fiber;
  if (world !== null || run.inProperty) return 0;
  run.inProperty = true;
  run.properties++;
  if (run.session !== null) run.session.started = run.properties;
  fiber.property = new Property(fiber);
  return run.properties;
};

/** The runner's case has ended before, so nothing waits here. */
export const sys_property_end = () => {
  self().property.close();
};

const session = () => self().run.session;

export const sys_session_seed = () => session()?.seed ?? 0;
export const sys_session_cases = () => session()?.cases ?? DEFAULT_CASES;
export const sys_session_name = () => session()?.name ?? "";

export const sys_session_entries = (number) => {
  const entries = session()?.entries ?? [];
  return $listOf(
    entries.filter(({ property }) => property === number).map(({ index, token }) => new $T2(index, token)),
  );
};

// By the codes of std/property.cheby. The last one is a failure whose shrunk
// case did not fail again, which has no draws to write down (D-1995).
const VERDICTS = ["passed", "failed", "unfollowable", "failed"];

export const sys_session_verdict = (index, verdict) => {
  const to = session();
  if (to === null) return;
  const draws = verdict < 2 ? lastValues() : [];
  (to.verdicts ??= []).push({ index, verdict: VERDICTS[verdict], draws });
};

const TARGETS = [null, "native", "js"];

export const sys_session_record = (number, token, replaces, target) => {
  const to = session();
  if (to === null) return;
  (to.recorded ??= []).push({
    property: number,
    token,
    draws: lastValues(),
    replaces: replaces === -1 ? null : replaces,
    target: TARGETS[target],
  });
};

/** The target byte of tokens that this target writes (D-2062). */
export const this_target = () => 2;

// Cases

export const sys_case_begin = (mode, prefix, world, stream, flags) => {
  self().property.last = null;
  $contractReset();
  const renders = (flags & RENDERS) !== 0;
  const opened = new Case(mode, [...$listArray(world)], stream, {
    renders,
    keepsOutput: (flags & KEEPS_OUTPUT) !== 0,
    races: (flags & RACES) !== 0,
    faults: (flags & FAULTS) !== 0,
  });
  opened.draws = new Draws(mode, $listArray(prefix), stream, renders);
};

export const sys_case_enter = () => {
  const { world, scope } = self();
  world.scope = scope;
  scope.encloses = world;
};

/** Keeps the seed until the case ends (D-1815). The key has its 64 bits. */
export const sys_case_hash_seed = (seed) => {
  self().world.setHashKey(new $HashKey(seed, $high(seed)));
};

export const sys_case_end = (failed) => self().property.endCase(failed ? "failed" : "returned");

/** Whether the running fiber belongs to a case, as its body or as another member. */
export const sys_case_open = () => self().world !== null;

/** What the case of the running fiber drew. */
const draws = () => self().world.draws;

export const sys_case_note = (note) => {
  const to = draws();
  const { record } = to;
  if (note >= 0) {
    if (record.length >= MOST_CHOICES) {
      to.isTooLarge = true;
      return false;
    }
    record.push(note);
  } else if (note === OPEN_SPAN) {
    to.open.push(record.length);
  } else if (note === CLOSE_SPAN) {
    if (to.open.length > 0) to.spans.push(new $T2(to.open.pop(), record.length));
  } else if (note === STEP) {
    to.isStep = true;
  }
  return true;
};

export const sys_case_read = (bound) => {
  const from = draws();
  const { prefix, record, mode, isStep } = from;
  from.isStep = false;
  const at = record.length;
  // A step of a machine past the end of the record stops the machine.
  if (isStep && mode === STRICT && bound >= 0 && at >= prefix.length) return 0;
  if (at < prefix.length && prefix[at] >= 0 && bound >= 0) {
    if (prefix[at] <= bound) return prefix[at];
    if (mode === LENIENT) return bound;
  }
  from.isOverrun = true;
  return -1;
};

export const sys_case_draw_begin = () => {
  const fiber = self();
  const { world } = fiber;
  if (world === null) return -1;
  if (world.drawer !== null) return -2;
  world.drawer = fiber;
  return (world.draws.renders ? 1 : 0) | (world.draws.mode === GENERATE ? 0 : 2);
};

export const sys_case_draw_end = (line, value) => {
  const { world } = self();
  const to = world.draws;
  world.drawer = null;
  to.isStep = false;
  if (line === "") return;
  to.lines.push(line);
  to.values.push(value);
};

export const sys_case_stream = () => draws().stream;
export const sys_case_set_stream = (state) => {
  draws().stream = state;
};

export const sys_case_skip = () => {
  draws().isSkipped = true;
};

export const sys_case_label = (text) => {
  draws().labels.add(text);
};

export const sys_case_tick = () => ++draws().ticks;

export const sys_case_fiber = () => self().member.number;

export const sys_case_name_scope = (path, line, column) => {
  self().world?.nameScope("property::run_parallel", `${path}:${line}:${column}`, true);
};

// What the case that ended last left

const last = () => self().property.last;

const lastValues = () => {
  const ended = last();
  return ended === null ? [] : ended.draws.values;
};

export const sys_run_labels = () => $listOf([...(last()?.draws.labels ?? [])].sort($compareText));
export const sys_run_draws = () =>
  (last()?.draws.lines ?? []).map((line) => line + "\n").join("");
export const sys_run_record = () => $listOf(last()?.draws.record ?? []);
export const sys_run_spans = () => $listOf(last()?.draws.spans ?? []);
export const sys_run_world = () => $listOf(last()?.world ?? []);
export const sys_run_world_lines = () => last()?.worldLines ?? "";
export const sys_run_ending = () => last()?.ending ?? "";

/** Ends the property and panics with its report (D-1979). */
export const sys_fail = (report, attach, path, line, column) => {
  const { property } = self();
  const panic = new $Panic(report, `${path}:${line}:${column}`);
  // The backtrace is the failing case's, or there is none.
  panic.stack = attach && property.last !== null ? property.last.stack : null;
  // A test's failure block shows the report alone (runtime-js/testhost.mjs).
  panic.isProperty = true;
  property.close();
  throw panic;
};
