// The kernels of std/channel.cheby, and what std/selector.mjs needs of a
// channel (§10.5).
//
// A kernel makes its result first. Then it changes the channel in one call of
// `serve`, which does all or nothing, and in assignments after it, because the
// host's stack may be full at any call (D-2277).
//
// A value that holds a handle has a count in `h`, and so has every result
// around it (js-backend.md §6). The kernels write both in place.

import {
  $drop,
  $dup,
  $err,
  $ErrNil,
  $f,
  $Handle,
  $None,
  $ok,
  $P,
  $Result,
  $some,
  $T2,
  $world,
} from "../runtime-js/rt.mjs";
import {
  checkChain,
  current,
  decide,
  glance,
  enqueue,
  firstParked,
  Queue,
  serve,
} from "../runtime-js/sched.mjs";

const OkNil = $ok(undefined);

class Channel {
  constructor(capacity) {
    this.capacity = capacity;
    /** The buffer: a ring whose length is a power of two, and what is in it. */
    this.ring = new Array(4).fill(undefined);
    this.start = 0;
    this.count = 0;
    /** The waits of receivers and of selectors' arms, and those of senders. */
    this.receivers = new Queue();
    this.senders = new Queue();
    /** Whether a handle of each end exists. */
    this.hasSender = true;
    this.hasReceiver = true;
  }
}

export class Sender extends $Handle {
  constructor(channel) {
    super();
    this.channel = channel;
  }
  /** The last `Sender` is gone: who waits for a value gets none. */
  $free() {
    const { channel } = this;
    channel.hasSender = false;
    for (let e = firstParked(channel.receivers); e !== null; e = firstParked(channel.receivers)) {
      const { w } = e;
      // A selector's wait has its own `finish`, which reads the arm.
      if (e === w) w.finish = closed;
      else w.x = e;
      serve(e, $ErrNil);
    }
  }
}
Sender.prototype.$name = "Sender";

export class Receiver extends $Handle {
  constructor(channel) {
    super();
    this.channel = channel;
  }
  /** The last `Receiver` is gone: senders keep their values. */
  $free() {
    const { channel } = this;
    channel.hasReceiver = false;
    for (let e = firstParked(channel.senders); e !== null; e = firstParked(channel.senders)) {
      e.finish = refused;
      serve(e, undefined);
    }
    while (channel.count > 0) $drop(take(channel));
  }
}
Receiver.prototype.$name = "Receiver";

const closed = () => {
  checkChain();
  return $ErrNil;
};

/** `Err(value)`, with a count of `value` taken. */
const refusal = (value) => $f($err($dup(value)));

const refused = (w) => {
  checkChain();
  return refusal(w.x);
};

// The buffer

/** Takes the oldest value out of the buffer, which has one. */
const take = (channel) => {
  const { ring, start } = channel;
  const value = ring[start];
  ring[start] = undefined;
  channel.start = (start + 1) & (ring.length - 1);
  channel.count--;
  return value;
};

/** A ring of twice the length with the values of `channel` from its start. */
const grown = (channel) => {
  const { ring, start, count } = channel;
  const next = new Array(ring.length * 2).fill(undefined);
  for (let i = 0; i < count; i++) next[i] = ring[(start + i) & (ring.length - 1)];
  return next;
};

// Kernels

const create = (capacity) => {
  const channel = new Channel(Math.max(capacity, 0));
  const ends = new $T2(new Sender(channel), new Receiver(channel));
  ends.h = 1;
  return ends;
};
export { create as new };

/**
 * Gives `value` to a fiber that waits for one, or to the buffer: 0, or 1 when
 * the channel is full and 2 when every `Receiver` is gone.
 */
const offer = (channel, value) => {
  if (!channel.hasReceiver) return 2;
  if (channel.receivers.head !== null) {
    const e = firstParked(channel.receivers);
    if (e !== null) {
      const result = new $Result(0, value);
      if (e !== e.w) e.w.x = e;
      serve(e, result);
      if (value !== undefined && value.h > 0) {
        value.h++;
        result.h = 1;
      }
      return 0;
    }
  }
  if (channel.count >= channel.capacity) return 1;
  if (channel.count === channel.ring.length) {
    const ring = grown(channel);
    channel.ring = ring;
    channel.start = 0;
  }
  if (value !== undefined && value.h > 0) value.h++;
  channel.ring[(channel.start + channel.count) & (channel.ring.length - 1)] = value;
  channel.count++;
  return 0;
};

export const send = (sender, value) =>
  $world.current === null
    ? sendNow(sender, value)
    : decide("channel::send", sender, () => sendNow(sender, value));
const sendNow = (sender, value) => {
  const { channel } = sender;
  const sent = offer(channel, value);
  if (sent === 0) return OkNil;
  if (sent === 2) return refusal(value);
  const w = current();
  w.op = "channel::send";
  // The caller keeps `value` while it waits, so nothing is counted yet.
  w.x = value;
  enqueue(channel.senders, w);
  return $P;
};

/**
 * What a receive gives that need not wait, or null: the oldest value, whose
 * place the first waiting sender takes, the value of a waiting sender, or
 * `Err(Nil)` once every `Sender` is gone.
 */
export const ready = (channel) => {
  if (channel.count > 0) {
    const { ring, start } = channel;
    const oldest = ring[start];
    const result = new $Result(0, oldest);
    if (oldest !== undefined && oldest.h > 0) result.h = 1;
    const e = channel.senders.head === null ? null : firstParked(channel.senders);
    if (e !== null) serve(e, OkNil);
    ring[start] = undefined;
    channel.start = (start + 1) & (ring.length - 1);
    if (e === null) {
      channel.count--;
    } else {
      const value = e.x;
      if (value !== undefined && value.h > 0) value.h++;
      ring[(channel.start + channel.count - 1) & (ring.length - 1)] = value;
    }
    return result;
  }
  if (channel.senders.head !== null) {
    const e = firstParked(channel.senders);
    if (e !== null) {
      const value = e.x;
      const result = new $Result(0, value);
      serve(e, OkNil);
      if (value !== undefined && value.h > 0) {
        value.h++;
        result.h = 1;
      }
      return result;
    }
  }
  return channel.hasSender ? null : $ErrNil;
};

/** Whether `ready` would give something. */
export const isReady = (channel) =>
  channel.count > 0 || !channel.hasSender || firstParked(channel.senders) !== null;

export const receive = (receiver) =>
  $world.current === null
    ? receiveNow(receiver)
    : decide("channel::receive", receiver, () => receiveNow(receiver));
const receiveNow = (receiver) => {
  const { channel } = receiver;
  const result = ready(channel);
  if (result !== null) return result;
  const w = current();
  w.op = "channel::receive";
  enqueue(channel.receivers, w);
  return $P;
};

/** Those of std::log, which the lines of a case's report name (D-2091). */
export const sys_send_for = (sender, value, caller) => {
  if ($world.current === null) return sendNow(sender, value);
  const op = $world.current.nameOfCall(caller, "channel::send");
  return decide(op, sender, () => sendNow(sender, value));
};
export const sys_receive_for = (receiver, caller) => {
  if ($world.current === null) return receiveNow(receiver);
  const op = $world.current.nameOfCall(caller, "channel::receive");
  return decide(op, receiver, () => receiveNow(receiver));
};

export const sys_send_now = (sender, value) => {
  glance(sender);
  return offer(sender.channel, value);
};

export const sys_receive_now = (receiver) => {
  glance(receiver);
  const result = ready(receiver.channel);
  return result === null ? $None : $f($some(result));
};
