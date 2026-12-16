// The kernels of std/random.cheby. The generator itself is Cheby code
// (ADR-0056). Here are the host's randomness and the seeded stream of the
// running fiber, which sched.mjs keeps.

import { popStream, pushStream, setStream, streamOn, streamState } from "../runtime-js/sched.mjs";

// The host gives many words for the price of one.
const words = new BigUint64Array(64);
const pool = { used: words.length };

/** 64 bits from the host's secure source. */
export const host_bits = () => {
  if (pool.used === words.length) {
    globalThis.crypto.getRandomValues(words);
    pool.used = 0;
  }
  const bits = words[pool.used];
  // A word that was given out is not kept.
  words[pool.used] = 0n;
  pool.used++;
  return bits;
};

export const sys_stream_on = () => streamOn();
export const sys_stream_state = () => streamState();
export const sys_stream_set = (state) => setStream(state);
export const sys_stream_push = (state) => pushStream(true, state);
export const sys_stream_pop = () => popStream();
