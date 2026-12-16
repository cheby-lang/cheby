// HalfSipHash-1-3, the hash of `Map`, `Set` and hashing on JS (D-2283): 32
// bits of result under a key of 64 bits. It is built from 32-bit additions,
// exclusive ors and rotations, so it needs no `BigInt`.
//
// The key is random per process, so that nobody can choose keys that collide
// (D-093). A collection keeps the key it was made under, because the key of
// the running code can change: a property case has one of its own (D-1815).

/** A key of 64 bits, in two halves. */
export class $HashKey {
  constructor(k0, k1) {
    this.k0 = k0 | 0;
    this.k1 = k1 | 0;
  }
}

/** The key that new collections get, in the field `key`. */
export const $hashing = (() => {
  const words = globalThis.crypto.getRandomValues(new Int32Array(2));
  return { key: new $HashKey(words[0], words[1]) };
})();

/** Makes `key` the key of new collections, and returns the one before it. */
export const $setHashKey = (key) => {
  const before = $hashing.key;
  $hashing.key = key;
  return before;
};

const V2 = 0x6c796765;
const V3 = 0x74656462;

/**
 * The three rounds that end a hash. `end` tells kinds of input apart whose
 * words could be the same.
 */
const finish = (v0, v1, v2, v3, end) => {
  v2 ^= end;
  for (let i = 0; i < 3; i++) {
    v0 = (v0 + v1) | 0;
    v1 = ((v1 << 5) | (v1 >>> 27)) ^ v0;
    v0 = (v0 << 16) | (v0 >>> 16);
    v2 = (v2 + v3) | 0;
    v3 = ((v3 << 8) | (v3 >>> 24)) ^ v2;
    v0 = (v0 + v3) | 0;
    v3 = ((v3 << 7) | (v3 >>> 25)) ^ v0;
    v2 = (v2 + v1) | 0;
    v1 = ((v1 << 13) | (v1 >>> 19)) ^ v2;
    v2 = (v2 << 16) | (v2 >>> 16);
  }
  return v1 ^ v3;
};

/** A hash under way, of values whose parts are hashed one after another. */
export class $HashState {
  constructor(key) {
    this.key = key;
    this.v0 = 0;
    this.v1 = 0;
    this.v2 = 0;
    this.v3 = 0;
    this.reset();
  }
  /** Starts again, as for a value on its own. */
  reset() {
    this.v0 = this.key.k0;
    this.v1 = this.key.k1;
    this.v2 = V2 ^ this.v0;
    this.v3 = V3 ^ this.v1;
  }
  /** Writes one word. */
  word(m) {
    let { v0, v1, v2, v3 } = this;
    v3 ^= m;
    v0 = (v0 + v1) | 0;
    v1 = ((v1 << 5) | (v1 >>> 27)) ^ v0;
    v0 = (v0 << 16) | (v0 >>> 16);
    v2 = (v2 + v3) | 0;
    v3 = ((v3 << 8) | (v3 >>> 24)) ^ v2;
    v0 = (v0 + v3) | 0;
    v3 = ((v3 << 7) | (v3 >>> 25)) ^ v0;
    v2 = (v2 + v1) | 0;
    v1 = ((v1 << 13) | (v1 >>> 19)) ^ v2;
    v2 = (v2 << 16) | (v2 >>> 16);
    this.v0 = v0 ^ m;
    this.v1 = v1;
    this.v2 = v2;
    this.v3 = v3;
  }
  /** The hash of what was written. */
  finish() {
    return finish(this.v0, this.v1, this.v2, this.v3, 0xfd);
  }
}

/** The upper 32 bits of an integer that is a number, with its sign. */
export const $high = (n) => Math.floor(n / 4294967296) | 0;

/** The hash of an integer that is a number. */
export const $hashInt = (n, key) => {
  const m = n | 0;
  if (m !== n) {
    const h = new $HashState(key);
    h.word(m);
    h.word($high(n));
    return h.finish();
  }
  let v0 = key.k0;
  let v1 = key.k1;
  let v2 = V2 ^ v0;
  let v3 = V3 ^ v1 ^ m;
  v0 = (v0 + v1) | 0;
  v1 = ((v1 << 5) | (v1 >>> 27)) ^ v0;
  v0 = (v0 << 16) | (v0 >>> 16);
  v2 = (v2 + v3) | 0;
  v3 = ((v3 << 8) | (v3 >>> 24)) ^ v2;
  v0 = (v0 + v3) | 0;
  v3 = ((v3 << 7) | (v3 >>> 25)) ^ v0;
  v2 = (v2 + v1) | 0;
  v1 = ((v1 << 13) | (v1 >>> 19)) ^ v2;
  v2 = (v2 << 16) | (v2 >>> 16);
  return finish(v0 ^ m, v1, v2, v3, 0xff);
};

/**
 * The hash of a string. Four units that are all below 256 go into one word,
 * until the first group that is not; from there on a word holds two units.
 * The place of that switch is hashed too, so no two strings give the same
 * words.
 */
export const $hashString = (s, key) => {
  const n = s.length;
  let v0 = key.k0;
  let v1 = key.k1;
  let v2 = V2 ^ v0;
  let v3 = V3 ^ v1;
  let i = 0;
  let wide = false;
  for (let last = false; !last; ) {
    let m;
    if (wide) {
      if (i + 2 <= n) {
        m = s.charCodeAt(i) | (s.charCodeAt(i + 1) << 16);
        i += 2;
      } else {
        m = (n << 16) | (i < n ? s.charCodeAt(i) : 0);
        last = true;
      }
    } else {
      // The word of the switch itself: the place where it is.
      m = i;
      wide = true;
      if (i + 4 <= n) {
        const a = s.charCodeAt(i);
        const b = s.charCodeAt(i + 1);
        const c = s.charCodeAt(i + 2);
        const d = s.charCodeAt(i + 3);
        if ((a | b | c | d) < 256) {
          m = a | (b << 8) | (c << 16) | (d << 24);
          i += 4;
          wide = false;
        }
      }
    }
    v3 ^= m;
    v0 = (v0 + v1) | 0;
    v1 = ((v1 << 5) | (v1 >>> 27)) ^ v0;
    v0 = (v0 << 16) | (v0 >>> 16);
    v2 = (v2 + v3) | 0;
    v3 = ((v3 << 8) | (v3 >>> 24)) ^ v2;
    v0 = (v0 + v3) | 0;
    v3 = ((v3 << 7) | (v3 >>> 25)) ^ v0;
    v2 = (v2 + v1) | 0;
    v1 = ((v1 << 13) | (v1 >>> 19)) ^ v2;
    v2 = (v2 << 16) | (v2 >>> 16);
    v0 ^= m;
  }
  return finish(v0, v1, v2, v3, 0xff);
};
