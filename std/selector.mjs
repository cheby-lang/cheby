// The kernels of std/selector.cheby (§10.6).

import { $drop, $dup, $ErrNil, $Handle, $None, $P, $room, $some, $f } from "../runtime-js/rt.mjs";
import { after, checkChain, current, enqueue, self, span, wake } from "../runtime-js/sched.mjs";
import { ready } from "./channel.mjs";

/**
 * A selector is a list of arms, the last added first, and adding one shares
 * the rest. An arm has a receiver, or a span in milliseconds.
 */
class Selector extends $Handle {
  constructor(rest, receiver, ms, apply) {
    super();
    this.rest = rest;
    this.receiver = receiver;
    this.ms = ms;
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

export const sys_new = () => new Selector(null, null, 0, undefined);

export const sys_add_receive = (selector, receiver, apply) =>
  new Selector($dup(selector), $dup(receiver), 0, $dup(apply));

export const sys_add_after = (selector, seconds, nanoseconds, apply) =>
  new Selector($dup(selector), null, span(seconds, nanoseconds), $dup(apply));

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
  $room();
  const arms = shuffled(selector);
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
    w.timer = after(soonest.ms, expire, new Entry(w, soonest));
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
  $room();
  const taken = takeReady(shuffled(selector));
  return taken === null ? $None : $f($some(taken));
};
