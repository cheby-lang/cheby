// The kernels of std/selector.cheby (§10.6).

import {
  $drop,
  $dup,
  $ErrNil,
  $f,
  $Handle,
  $None,
  $P,
  $room,
  $some,
  $world,
} from "../runtime-js/rt.mjs";
import {
  after,
  checkChain,
  checkMade,
  current,
  enqueue,
  self,
  span,
  wake,
} from "../runtime-js/sched.mjs";
import { isReady, ready } from "./channel.mjs";

/**
 * A selector is a list of arms, the last added first, and adding one shares
 * the rest. An arm has a receiver, or a span, also in milliseconds. A selector
 * belongs to the case of a property in which its empty one was made (D-2055).
 */
class Selector extends $Handle {
  constructor(rest, receiver, seconds, nanoseconds, apply) {
    super();
    if (rest !== null) this.made = rest.made;
    this.rest = rest;
    this.receiver = receiver;
    this.seconds = seconds;
    this.nanoseconds = nanoseconds;
    this.ms = receiver === null ? span(seconds, nanoseconds) : 0;
    this.apply = apply;
  }
  $free() {
    if (this.rest === null) return;
    $drop(this.rest);
    if (this.receiver !== null) $drop(this.receiver);
    $drop(this.apply);
  }
}
Selector.prototype.$name = "Selector";

export const sys_new = () => new Selector(null, null, 0, 0, undefined);

export const sys_add_receive = (selector, receiver, apply) => {
  checkMade(selector);
  return new Selector($dup(selector), $dup(receiver), 0, 0, $dup(apply));
};

export const sys_add_after = (selector, seconds, nanoseconds, apply) => {
  checkMade(selector);
  return new Selector($dup(selector), null, seconds, nanoseconds, $dup(apply));
};

/** The arms in an order that is drawn at random, so that no arm starves. */
const shuffled = (selector) => {
  const arms = [];
  for (let s = selector; s.rest !== null; s = s.rest) arms.push(s);
  for (let i = arms.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    const arm = arms[i];
    arms[i] = arms[j];
    arms[j] = arm;
  }
  return arms;
};

/**
 * The arms in a case of a property, which draws nothing at random: the case
 * chooses among the ones that are ready, or, when the select `waits`, among
 * the timers that are due first (D-2044, D-2045). The others follow in the
 * order in which they were added.
 */
const chosen = (world, selector, waits) => {
  const arms = [];
  for (let s = selector; s.rest !== null; s = s.rest) arms.unshift(s);
  let among = arms.filter((arm) =>
    arm.receiver === null ? arm.ms <= 0 : isReady(arm.receiver.channel),
  );
  if (among.length === 0 && waits) {
    const timers = arms.filter(({ receiver }) => receiver === null);
    const soonest = Math.min(...timers.map(({ ms }) => ms));
    among = timers.filter(({ ms }) => ms === soonest);
  }
  if (among.length < 2) return arms;
  const places = among.map((arm) => arms.indexOf(arm));
  const [first] = arms.splice(places[world.chooseArm(places, arms.length)], 1);
  return [first, ...arms];
};

const checkArms = (world, selector) => {
  world.check(selector);
  for (let s = selector; s.rest !== null; s = s.rest) {
    if (s.receiver !== null) world.check(s.receiver);
  }
};

/**
 * Takes from the first arm of `arms` that is ready and returns its function,
 * or null when none is.
 */
const takeReady = (arms) => {
  for (const arm of arms) {
    if (arm.receiver === null) {
      if (arm.ms <= 0) return $dup(arm.apply);
    } else {
      const result = ready(arm.receiver.channel);
      if (result !== null) {
        select(result);
        return $dup(arm.apply);
      }
    }
  }
  return null;
};

/** Keeps `result` for `take_selected`, which the arm's function calls first. */
const select = (result) => {
  const fiber = self();
  $drop(fiber.selected);
  fiber.selected = result;
};

/** An arm's entry in the queue of its channel, or of its timer. */
class Entry {
  constructor(w, arm) {
    this.w = w;
    this.arm = arm;
    this.queue = null;
    this.prev = null;
    this.next = null;
  }
}

export const sys_wait = (selector) => {
  const { current: world } = $world;
  if (world === null) return waitFor(null, shuffled(selector));
  checkArms(world, selector);
  return world.decide("selector::select", null, () =>
    waitFor(world, chosen(world, selector, true)),
  );
};

const waitFor = (world, arms) => {
  $room();
  const taken = takeReady(arms);
  if (taken !== null) return taken;
  const w = current();
  w.op = "selector::select";
  w.finish = selected;
  w.arms = [];
  let soonest = null;
  for (const arm of arms) {
    if (arm.receiver === null) {
      if (soonest === null || arm.ms < soonest.ms) soonest = arm;
    } else {
      const entry = new Entry(w, arm);
      w.arms.push(entry);
      enqueue(arm.receiver.channel.receivers, entry);
    }
  }
  if (soonest !== null && soonest.ms !== Infinity) {
    const entry = new Entry(w, soonest);
    w.timer =
      world === null
        ? after(soonest.ms, expire, entry)
        : world.arm(soonest.seconds, soonest.nanoseconds, expire, entry, w.op);
  }
  return $P;
};

const expire = (entry) => {
  const { w } = entry;
  if (wake(w, undefined)) w.x = entry;
};

/** The fiber goes on: the channel that won has put its entry in `x`. */
const selected = (w) => {
  const { arm } = w.x;
  if (arm.receiver !== null) {
    if (w.value === $ErrNil) checkChain();
    select(w.value);
  }
  return $dup(arm.apply);
};

export const take_selected = (_receiver) => {
  const fiber = self();
  const { selected: result } = fiber;
  fiber.selected = undefined;
  return result;
};

export const sys_select_now = (selector) => {
  const { current: world } = $world;
  if (world !== null) {
    checkArms(world, selector);
    world.glance();
  }
  $room();
  const taken = takeReady(world === null ? shuffled(selector) : chosen(world, selector, false));
  return taken === null ? $None : $f($some(taken));
};
