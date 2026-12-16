// The correctly rounded math functions of std::float (D-396, ADR-0054): pow,
// exp, ln, sin, cos, tan and atan2, the same results as native on every host.
// The host's own Math.sin and the others differ between engines.
//
// They are those of crates/cheby_runtime/src/num/math. A fast phase computes
// with double-doubles and an error bound, and gives up when the bound leaves
// two candidates (Ziv's test). The accurate phase then computes with more and
// more bits until one candidate is left. What the fast phase does is written
// here as in fast.rs, whose tests check the bounds, so a change there is made
// here too. The accurate phase has its own form, over `BigInt`.
//
// exp, ln, sin, cos and tan have a quick phase before these two. It keeps
// about 65 bits instead of 95 and allocates nothing, which decides more than
// 99 of 100 arguments in a fifth of the time. tests/math.test.mjs checks its
// bounds against the fast phase.

import {
  ATAN,
  COS,
  EXP2_COARSE,
  EXP2_FINE,
  HALF_PI,
  HALF_PI_PARTS,
  LN,
  LN2,
  LN2_DIGITS,
  LN2_EXPONENT,
  LN_C,
  PI,
  PI_DIGITS,
  PI_EXPONENT,
  SIN,
} from "./math_tables.mjs";

// Powers of two and the parts of a number

const LOWEST_POWER = -1074;
const POWERS = new Float64Array(1024 - LOWEST_POWER);
for (let power = 2 ** -1074, i = 0; i < POWERS.length; i++, power *= 2) POWERS[i] = power;

/** `2^k` exactly, for `k` from -1074 to 1023. `Math.pow` promises less. */
const pow2 = (k) => POWERS[k - LOWEST_POWER];

const floatPart = new Float64Array(1);
const intParts = new Uint32Array(floatPart.buffer);
const HIGH = new Uint8Array(new Uint16Array([1]).buffer)[0] === 1 ? 1 : 0;

/** The high 32 bits of the binary64 `x`. */
const highWord = (x) => {
  floatPart[0] = x;
  return intParts[HIGH];
};

/** `x` with its exponent field set to that of numbers in [1, 2). */
const significand = (x) => {
  floatPart[0] = x;
  intParts[HIGH] = (intParts[HIGH] & 0x800fffff) | 0x3ff00000;
  return floatPart[0];
};

// Double-doubles: a number as the unevaluated sum of two

class Dd {
  constructor(hi, lo) {
    this.hi = hi;
    this.lo = lo;
  }
}

/** Entry `i` of a table of double-doubles. */
const entry = (table, i) => new Dd(table[2 * i], table[2 * i + 1]);

/** `a + b` exactly. */
const twoSum = (a, b) => {
  const s = a + b;
  const bb = s - a;
  return new Dd(s, a - (s - bb) + (b - bb));
};

/** `a + b` exactly, for `|a| >= |b|`. */
const fastTwoSum = (a, b) => {
  const s = a + b;
  return new Dd(s, b - (s - a));
};

const SPLIT = 134217729;

/** `a * b` exactly, by Dekker, because JS has no fused multiply-add. */
const twoProd = (a, b) => {
  const p = a * b;
  const at = SPLIT * a;
  const ah = at - (at - a);
  const al = a - ah;
  const bt = SPLIT * b;
  const bh = bt - (bt - b);
  const bl = b - bh;
  return new Dd(p, ah * bh - p + ah * bl + al * bh + al * bl);
};

const negate = (a) => new Dd(-a.hi, -a.lo);

const add = (a, b) => {
  const s = twoSum(a.hi, b.hi);
  const t = twoSum(a.lo, b.lo);
  const u = fastTwoSum(s.hi, s.lo + t.hi);
  return fastTwoSum(u.hi, u.lo + t.lo);
};

const addNumber = (a, b) => add(a, new Dd(b, 0));

const multiply = (a, b) => {
  const p = twoProd(a.hi, b.hi);
  return fastTwoSum(p.hi, p.lo + (a.hi * b.lo + a.lo * b.hi));
};

const multiplyNumber = (a, b) => {
  const p = twoProd(a.hi, b);
  return fastTwoSum(p.hi, p.lo + a.lo * b);
};

const divide = (a, b) => {
  const q1 = a.hi / b.hi;
  const r1 = add(a, negate(multiplyNumber(b, q1)));
  const q2 = r1.hi / b.hi;
  const r2 = add(r1, negate(multiplyNumber(b, q2)));
  const q3 = r2.hi / b.hi;
  return addNumber(fastTwoSum(q1, q2), q3);
};

/** `a * 2^k`, in two steps so that neither leaves the range early. */
const scale = (a, k) => {
  const half = Math.floor(k / 2);
  const x = pow2(half);
  const y = pow2(k - half);
  return new Dd(a.hi * x * y, a.lo * x * y);
};

const TINY_45 = pow2(-45);
const TINY_49 = pow2(-49);
const TINY_50 = pow2(-50);
const TINY_65 = pow2(-65);
const TINY_80 = pow2(-80);
const TINY_86 = pow2(-86);
const TINY_90 = pow2(-90);
const TINY_93 = pow2(-93);
const TINY_94 = pow2(-94);
const TINY_95 = pow2(-95);
const TINY_96 = pow2(-96);
const TINY_98 = pow2(-98);
const TINY_100 = pow2(-100);

/** What the fast phase returns when it cannot decide. No result is null. */
const UNDECIDED = null;

/** `hi + lo` rounded, when every value within `bound` of it rounds the same. */
const roundSum = (hi, lo, bound) => {
  if (!(Number.isFinite(hi) && Number.isFinite(lo) && Number.isFinite(bound))) return UNDECIDED;
  const wide = bound + (Math.abs(lo) + bound) * TINY_50 + Math.abs(hi) * TINY_100;
  const up = hi + (lo + wide);
  return up === hi + (lo - wide) ? up : UNDECIDED;
};

const roundChecked = (v, bound) => roundSum(v.hi, v.lo, bound);

/** The whole number nearest to `x`, halves away from zero. */
const nearest = (x) => (x < 0 ? -Math.floor(0.5 - x) : Math.floor(x + 0.5));

const clamp = (n, low, high) => (n < low ? low : n > high ? high : n);

// Second results of the functions below, kept here so that a call allocates
// nothing for them: the error bound of a `…Core` or `quick…` function, and
// the low part of a `quick…` function's result. An array holds them, because
// an engine allocates each number that it stores in a variable of a module.
const second = new Float64Array(2);
const BOUND = 0;
const LOW = 1;

const INV_LN2_256 = 369.3299304675746;
const STEP_HI = LN2[0] / 256;
const STEP_LO = LN2[1] / 256;

/** `e^z` with a relative error bound, or undecided below the range. */
const expCore = (z) => {
  const k = nearest(z.hi * INV_LN2_256);
  const p = twoProd(k, STEP_HI);
  const s = twoSum(z.hi, -p.hi);
  const r = twoSum(s.hi, s.lo - p.lo + (z.lo - k * STEP_LO));
  const rh = r.hi;
  const r2 = multiply(r, r);
  const tail =
    rh *
    r2.hi *
    (1 / 6 + rh * (1 / 24 + rh * (1 / 120 + rh * (1 / 720 + rh * (1 / 5040 + rh / 40320)))));
  const q = addNumber(add(r, new Dd(r2.hi / 2, r2.lo / 2)), tail);
  const e = Math.floor(k / 256);
  if (e < -960) return UNDECIDED;
  const i = k - e * 256;
  const table = multiply(entry(EXP2_COARSE, i >> 4), entry(EXP2_FINE, i & 15));
  second[BOUND] = Math.abs(tail) * TINY_45 + TINY_86;
  return scale(add(table, multiply(table, q)), e);
};

const fastExp = (x) => {
  if (!(x >= -708 && x <= 709)) return UNDECIDED;
  const value = expCore(new Dd(x, 0));
  return value === UNDECIDED ? UNDECIDED : roundChecked(value, Math.abs(value.hi) * second[BOUND]);
};

const LN_FIRST = -75;
const LN_LAST = 106;
const LN2_DD = new Dd(LN2[0], LN2[1]);
const THREE = new Dd(3, 0);

/** `ln x` for a positive `x`, with an absolute error bound. */
const lnCore = (x) => {
  const small = x < 2 ** -1022;
  const normal = small ? x * 2 ** 54 : x;
  let m = significand(normal);
  let e = (highWord(normal) >>> 20) - 1023 - (small ? 54 : 0);
  if (m > Math.SQRT2) {
    m /= 2;
    e++;
  }
  const slot = clamp(nearest((m - 1) * 256), LN_FIRST, LN_LAST) - LN_FIRST;
  const minusLnC = entry(LN, slot);
  const p = twoProd(m, LN_C[slot]);
  const r = twoSum(p.hi - 1, p.lo);
  const rh = r.hi;
  const r2 = multiply(r, r);
  const r3 = multiply(r2, r);
  const tail =
    r2.hi *
    r2.hi *
    (-0.25 +
      rh *
        (0.2 +
          rh *
            (-1 / 6 +
              rh *
                (1 / 7 +
                  rh * (-0.125 + rh * (1 / 9 + rh * (-0.1 + rh * (1 / 11 - rh / 12))))))));
  const series = addNumber(
    add(add(r, new Dd(-r2.hi / 2, -r2.lo / 2)), divide(r3, THREE)),
    tail,
  );
  const magnitude = LN2[0] * Math.abs(e) + Math.abs(minusLnC.hi) + Math.abs(rh);
  second[BOUND] = Math.abs(tail) * TINY_45 + Math.abs(rh) * TINY_94 + magnitude * TINY_96;
  return add(add(multiplyNumber(LN2_DD, e), minusLnC), series);
};

const fastLn = (x) => roundChecked(lnCore(x), second[BOUND]);

const [P1, P2, P3] = HALF_PI_PARTS;
const TWO_OVER_PI = 0.6366197723675814;

/**
 * The sine of `x` (`odd` 0) or its cosine (`odd` 1), for
 * `|x| <= 10^6`, with an absolute error bound.
 */
const sinCosCore = (x, odd) => {
  let r;
  let quadrant = 0;
  let reduced = 0;
  if (Math.abs(x) < Math.PI / 4) {
    r = new Dd(x, 0);
  } else {
    const k = nearest(x * TWO_OVER_PI);
    const s = twoSum(x - k * P1, -(k * P2));
    const p = twoProd(k, P3);
    const r1 = twoSum(s.hi, -p.hi);
    r = twoSum(r1.hi, s.lo + r1.lo - p.lo);
    quadrant = k & 3;
    reduced = TINY_93;
  }
  const negative = r.hi < 0;
  const ar = negative ? negate(r) : r;
  const j = clamp(nearest(ar.hi * 64), 0, 51);
  const sa = entry(SIN, j);
  const ca = entry(COS, j);
  const d = addNumber(twoSum(ar.hi, -j / 64), ar.lo);
  const d2 = multiply(d, d);
  const z = d2.hi;
  const sinTail =
    d.hi *
    z *
    (-1 / 6 + z * (1 / 120 + z * (-1 / 5040 + z * (1 / 362880 - z / 39916800))));
  const cosTail =
    z * z * (1 / 24 + z * (-1 / 720 + z * (1 / 40320 + z * (-1 / 3628800 + z / 479001600))));
  const sinD = addNumber(d, sinTail);
  const cosD = addNumber(new Dd(-d2.hi / 2, -d2.lo / 2), cosTail);
  second[BOUND] = (Math.abs(sinTail) + Math.abs(cosTail)) * TINY_45 + reduced + TINY_94;
  // The sine in quadrant 1 is the cosine of the rest, and so on around.
  const turns = (quadrant + odd) & 3;
  if ((turns & 1) === 1) {
    const cos = add(add(ca, multiply(ca, cosD)), negate(multiply(sa, sinD)));
    return turns === 3 ? negate(cos) : cos;
  }
  const sin = add(add(sa, multiply(sa, cosD)), multiply(ca, sinD));
  return negative === (turns === 2) ? sin : negate(sin);
};

const fastTan = (x) => {
  const sin = sinCosCore(x, 0);
  const cos = sinCosCore(x, 1);
  const tan = divide(sin, cos);
  // Both have the same bound.
  const wide = second[BOUND];
  const relative = wide / Math.abs(sin.hi) + wide / Math.abs(cos.hi) + TINY_98;
  return roundChecked(tan, Math.abs(tan.hi) * relative);
};

const HALF_PI_DD = new Dd(HALF_PI[0], HALF_PI[1]);
const PI_DD = new Dd(PI[0], PI[1]);

const fastAtan2 = (y, x) => {
  const ay = Math.abs(y);
  const ax = Math.abs(x);
  const swap = ay > ax;
  const shift = -exponentOf(swap ? ay : ax);
  const num = scale(new Dd(swap ? ax : ay, 0), shift).hi;
  const den = scale(new Dd(swap ? ay : ax, 0), shift).hi;
  if (num < 2 ** -900 || !(den >= 1 && den < 2)) return UNDECIDED;
  const ratio = divide(new Dd(num, 0), new Dd(den, 0));
  const j = clamp(nearest(ratio.hi * 64), 0, 64);
  const base = entry(ATAN, j);
  let u = ratio;
  if (j !== 0) {
    const c = j / 64;
    const top = addNumber(twoSum(ratio.hi, -c), ratio.lo);
    u = divide(top, addNumber(multiplyNumber(ratio, c), 1));
  }
  const z = u.hi * u.hi;
  const tail =
    u.hi *
    z *
    (-1 / 3 + z * (0.2 + z * (-1 / 7 + z * (1 / 9 + z * (-1 / 11 + z / 13)))));
  let angle = add(base, addNumber(u, tail));
  let wide = Math.abs(tail) * TINY_45 + (base.hi + Math.abs(u.hi)) * TINY_94;
  if (swap) {
    angle = add(HALF_PI_DD, negate(angle));
    wide += TINY_95;
  }
  if (x < 0) {
    angle = add(PI_DD, negate(angle));
    wide += TINY_94;
  }
  return roundChecked(y < 0 ? negate(angle) : angle, wide);
};

const fastPow = (ax, y) => {
  if (Math.abs(y) > 2 ** 900) return UNDECIDED;
  const ln = lnCore(ax);
  const lnBound = second[BOUND];
  const p = twoProd(y, ln.hi);
  const z = fastTwoSum(p.hi, p.lo + y * ln.lo);
  if (!(z.hi >= -708 && z.hi <= 709)) return UNDECIDED;
  const value = expCore(z);
  if (value === UNDECIDED) return UNDECIDED;
  const zBound = Math.abs(y) * lnBound + Math.abs(z.hi) * TINY_100;
  return roundChecked(value, Math.abs(value.hi) * (second[BOUND] + 1.01 * zBound));
};

// The quick phase: a table's double-double and one exact product, and plain
// numbers for what is small enough

/** 2^(i/256), i from 0 to 255, as double-doubles. */
const EXP2 = new Float64Array(512);
for (let i = 0; i < 256; i++) {
  const power = multiply(entry(EXP2_COARSE, i >> 4), entry(EXP2_FINE, i & 15));
  EXP2[2 * i] = power.hi;
  EXP2[2 * i + 1] = power.lo;
}

/** `x` without its last `dropped` bits or so (Veltkamp). */
const shortened = (x, dropped) => {
  const t = x * (2 ** dropped + 1);
  return t - (t - x);
};

// ln 2 / 256 and ln 2, each as a part so short that its product with an
// exponent below is exact, and the rest.
const STEP_1 = shortened(STEP_HI, 19);
const STEP_2 = STEP_HI - STEP_1 + STEP_LO;
const LN2_1 = shortened(LN2[0], 12);
const LN2_2 = LN2[0] - LN2_1 + LN2[1];

/** `e^x`, or undecided. */
const quickExp = (x) => {
  if (!(x >= -708 && x <= 709)) return UNDECIDED;
  const k = nearest(x * INV_LN2_256);
  const rough = x - k * STEP_1;
  const r = rough - k * STEP_2;
  const rest = rough - r - k * STEP_2;
  // e^r - 1 - r.
  const t = rest + r * r * (0.5 + r * (1 / 6 + r * (1 / 24 + r * (1 / 120 + r / 720))));
  const e = k >> 8;
  const i = 2 * (k & 255);
  const high = EXP2[i];
  const low = EXP2[i + 1];
  const p = high * r;
  const ht = SPLIT * high;
  const hh = ht - (ht - high);
  const hl = high - hh;
  const rt = SPLIT * r;
  const rh = rt - (rt - r);
  const rl = r - rh;
  const pe = hh * rh - p + hh * rl + hl * rh + hl * rl;
  const sum = high + p;
  const value = roundSum(sum, high - sum + p + (low + high * t + pe + low * r), TINY_65);
  return value === UNDECIDED ? UNDECIDED : value * pow2(e);
};

/** The high part of `ln x` for a positive `x`. */
const quickLn = (x) => {
  const small = x < 2 ** -1022;
  let m = significand(small ? x * 2 ** 54 : x);
  let e = (highWord(small ? x * 2 ** 54 : x) >>> 20) - 1023 - (small ? 54 : 0);
  if (m > Math.SQRT2) {
    m /= 2;
    e++;
  }
  const slot = clamp(nearest((m - 1) * 256), LN_FIRST, LN_LAST) - LN_FIRST;
  const c = LN_C[slot];
  const base = LN[2 * slot];
  // r = m c - 1.
  const p = m * c;
  const mt = SPLIT * m;
  const mh = mt - (mt - m);
  const ml = m - mh;
  const ct = SPLIT * c;
  const ch = ct - (ct - c);
  const cl = c - ch;
  const pe = mh * ch - p + mh * cl + ml * ch + ml * cl;
  const p1 = p - 1;
  const r = p1 + pe;
  const r2 = r * r;
  // ln(1 + r) - r.
  const tail =
    r2 *
    (-0.5 + r * (1 / 3 + r * (-0.25 + r * (0.2 + r * (-1 / 6 + r * (1 / 7 - r * 0.125))))));
  const twos = e * LN2_1;
  const s = twos + base;
  const se = s - twos;
  const sum = s + r;
  const sume = sum - s;
  second[LOW] =
    twos - (s - se) + (base - se) +
    (s - (sum - sume) + (r - sume)) +
    (e * LN2_2 + LN[2 * slot + 1] + (p1 - r + pe) + tail);
  second[BOUND] =
    r2 * TINY_50 + (Math.abs(twos) + Math.abs(base)) * TINY_80 + Math.abs(r) * TINY_90;
  return sum;
};

/** The high part of what `sinCosCore` gives. */
const quickSinCos = (x, odd) => {
  let r = x;
  let rest = 0;
  let quadrant = odd;
  if (x > Math.PI / 4 || x < -Math.PI / 4) {
    const k = nearest(x * TWO_OVER_PI);
    const a = x - k * P1;
    const b = k * P2;
    const s = a - b;
    const sb = s - a;
    const c = k * P3;
    r = s - c;
    const rb = r - s;
    rest = a - (s - sb) - (b + sb) + (s - (r - rb) - (c + rb));
    quadrant += k;
  }
  const negative = r < 0;
  if (negative) {
    r = -r;
    rest = -rest;
  }
  const j = nearest(r * 64);
  const d = r - j / 64;
  const z = d * d;
  const sinTail =
    d * z * (-1 / 6 + z * (1 / 120 + z * (-1 / 5040 + z * (1 / 362880)))) + rest;
  const cosD = -0.5 * z + z * z * (1 / 24 + z * (-1 / 720 + z * (1 / 40320))) - d * rest;
  // sin(j/64 + d) = s + s cosD + c sinD, and the cosine is c + c cosD - s sinD.
  const isCos = (quadrant & 1) === 1;
  const first = isCos ? COS : SIN;
  const other = isCos ? SIN : COS;
  const high = first[2 * j];
  const low = first[2 * j + 1];
  const factor = isCos ? -other[2 * j] : other[2 * j];
  const factorLow = isCos ? -other[2 * j + 1] : other[2 * j + 1];
  const p = factor * d;
  const ft = SPLIT * factor;
  const fh = ft - (ft - factor);
  const fl = factor - fh;
  const dt = SPLIT * d;
  const dh = dt - (dt - d);
  const dl = d - dh;
  const pe = fh * dh - p + fh * dl + fl * dh + fl * dl;
  const sum = high + p;
  const se = sum - high;
  const lower =
    high - (sum - se) + (p - se) +
    (low + (high + low) * cosD + factor * sinTail + factorLow * d + pe);
  second[BOUND] =
    (Math.abs(sinTail) + Math.abs(cosD) * high) * TINY_49 + (rest === 0 ? 0 : TINY_90);
  // The sine of a negative rest is negative, and the halves of the circle
  // differ in their sign.
  const flip = ((quadrant & 2) === 2) !== (negative && !isCos);
  second[LOW] = flip ? -lower : lower;
  return flip ? -sum : sum;
};

/** `tan x`, or undecided. */
const quickTan = (x) => {
  // Each high part is made the nearest number to its sum, so that the
  // correction below, which takes the low parts once, is enough.
  const sinHigh = quickSinCos(x, 0);
  const sin = sinHigh + second[LOW];
  const sinLow = second[LOW] - (sin - sinHigh);
  const sinBound = second[BOUND];
  const cosHigh = quickSinCos(x, 1);
  const cos = cosHigh + second[LOW];
  const cosLow = second[LOW] - (cos - cosHigh);
  const cosBound = second[BOUND];
  const q = sin / cos;
  const p = q * cos;
  const qt = SPLIT * q;
  const qh = qt - (qt - q);
  const ql = q - qh;
  const ct = SPLIT * cos;
  const ch = ct - (ct - cos);
  const cl = cos - ch;
  const pe = qh * ch - p + qh * cl + ql * ch + ql * cl;
  const low = (sin - p - pe + sinLow - q * cosLow) / cos;
  const wide =
    (sinBound / Math.abs(sin) + cosBound / Math.abs(cos)) * 1.01 + TINY_98;
  return roundSum(q, low, Math.abs(q) * wide);
};

// The accurate phase: a big number is m * 2^e, with `m` a `BigInt` that is
// cut to a precision in bits after each step

class Big {
  constructor(m, e) {
    this.m = m;
    this.e = e;
  }
}

/** The number of bits of `m`, for `m > 0n`. */
const bitLength = (m) => {
  const digits = m.toString(16);
  return digits.length * 4 - Math.clz32(parseInt(digits[0], 16)) + 28;
};

/** The exponent of the most significant bit of `|a|`. */
const topOf = (a) => bitLength(a.m < 0n ? -a.m : a.m) - 1 + a.e;

/** `m * 2^e` with at most `bits` bits, cut toward negative infinity. */
const cut = (m, e, bits) => {
  if (m === 0n) return new Big(0n, 0);
  const excess = bitLength(m < 0n ? -m : m) - bits;
  return excess > 0 ? new Big(m >> BigInt(excess), e + excess) : new Big(m, e);
};

/** The finite `x` exactly. */
const big = (x) => {
  if (x === 0) return new Big(0n, 0);
  const high = highWord(x);
  const low = intParts[1 - HIGH];
  const field = (high >>> 20) & 0x7ff;
  const fraction = (high & 0xfffff) * 2 ** 32 + low;
  const m = BigInt(field === 0 ? fraction : fraction + 2 ** 52);
  return new Big(high >>> 31 === 1 ? -m : m, (field === 0 ? 1 : field) - 1075);
};

/** The exponent of the most significant bit of `x`, finite and not 0. */
const exponentOf = (x) => {
  const field = (highWord(x) >>> 20) & 0x7ff;
  return field === 0 ? ((highWord(x * 2 ** 54) >>> 20) & 0x7ff) - 1077 : field - 1023;
};

const ONE = new Big(1n, 0);
const shift = (a, k) => new Big(a.m, a.e + k);
const minus = (a) => new Big(-a.m, a.e);
const times = (a, b, bits) => cut(a.m * b.m, a.e + b.e, bits);

const plus = (a, b, bits) => {
  if (a.m === 0n) return b;
  if (b.m === 0n) return a;
  const [high, low] = a.e >= b.e ? [a, b] : [b, a];
  const gap = high.e - low.e;
  // A part below every kept bit changes nothing but costs its length.
  if (gap > 2 * bits && topOf(low) < high.e - bits) return high;
  return cut((high.m << BigInt(gap)) + low.m, low.e, bits);
};

/** `a / b` to `bits` bits. */
const over = (a, b, bits) => {
  if (a.m === 0n) return a;
  const room = bits + 1 + topOf(b) - b.e - (topOf(a) - a.e);
  const up = room > 0 ? room : 0;
  return cut((a.m << BigInt(up)) / b.m, a.e - up - b.e, bits);
};

/** `a / n` for a small positive integer `n`. */
const overInt = (a, n, bits) => over(a, new Big(BigInt(n), 0), bits);

/** The square root of `a`, for `a > 0`, to `bits` bits. */
const root = (a, bits) => {
  let up = Math.max(2 * bits + 2 - bitLength(a.m), 0);
  if (((a.e - up) & 1) !== 0) up++;
  const n = a.m << BigInt(up);
  let guess = 1n << BigInt((bitLength(n) + 1) >> 1);
  for (;;) {
    const next = (guess + n / guess) >> 1n;
    if (next >= guess) return cut(guess, (a.e - up) / 2, bits);
    guess = next;
  }
};

/** `a` as a number, near enough to choose a reduction with. */
const approximate = (a) => {
  const short = cut(a.m, a.e, 53);
  return Number(short.m) * 2 ** short.e;
};

/**
 * `a` rounded to binary64, to nearest and ties to even, when its first
 * `trusted` bits decide it, and undecided otherwise. An infinite `trusted`
 * takes `a` as exact.
 */
const round = (a, trusted) => {
  if (a.m === 0n) return 0;
  const negative = a.m < 0n;
  const m = negative ? -a.m : a.m;
  const length = bitLength(m);
  const top = length - 1 + a.e;
  if (top >= 1024) return negative ? -Infinity : Infinity;
  // The weight of the last kept bit.
  const ulp = Math.max(top - 52, -1074);
  const dropped = ulp - a.e;
  let q = m;
  let up = 0n;
  if (dropped > 0) {
    const places = BigInt(dropped);
    q = m >> places;
    const rest = m - (q << places);
    const half = 1n << (places - 1n);
    if (trusted !== Infinity) {
      // The bits after the rounding bit must not all be its opposite as
      // far as they are trusted: the exact value may then lie on the other
      // side of the midpoint, or of the number.
      const doubt = length > trusted ? 1n << BigInt(length - trusted) : 1n;
      const distance = rest < half ? half - rest : rest - half;
      if (distance <= doubt) return UNDECIDED;
    }
    if (rest > half || (rest === half && (q & 1n) === 1n)) up = 1n;
  } else if (dropped < 0) {
    q = m << BigInt(-dropped);
  }
  const value = Number(q + up) * pow2(Math.min(ulp, 971));
  return negative ? -value : value;
};

const GUARD = 64;

/** Rounds what `f` computes, with more bits until they decide. */
const ziv = (f) => {
  let last = ONE;
  for (const bits of [192, 384, 768, 1536, 3072]) {
    last = f(bits);
    const value = round(last, bits - GUARD);
    if (value !== UNDECIDED) return value;
  }
  return round(last, Infinity);
};

const PI_BIG = new Big(PI_DIGITS, PI_EXPONENT);
const LN2_BIG = new Big(LN2_DIGITS, LN2_EXPONENT);
const CONSTANT_BITS = 2560;

/** `atan(1/n)` for a small integer `n`. */
const atanInverse = (n, bits) => atanSeries(over(ONE, new Big(BigInt(n), 0), bits), bits, true);

/** π, of which the table holds 2560 bits. */
const pi = (bits) => {
  if (bits <= CONSTANT_BITS) return cut(PI_BIG.m, PI_BIG.e, bits);
  const work = bits + 64;
  // Machin's formula.
  return plus(shift(atanInverse(5, work), 4), minus(shift(atanInverse(239, work), 2)), work);
};

/** ln 2, of which the table holds 2560 bits. */
const ln2 = (bits) => {
  if (bits <= CONSTANT_BITS) return cut(LN2_BIG.m, LN2_BIG.e, bits);
  const work = bits + 64;
  return shift(atanSeries(over(ONE, new Big(3n, 0), work), work, false), 1);
};

/** Whether `term` is too small to change `bits` bits of `sum`. */
const negligible = (term, sum, bits) =>
  term.m === 0n || topOf(term) < topOf(sum) - (bits + 8);

/**
 * `atan z` when the signs alternate and `atanh z` when they do not, by
 * their series, for a small `z`.
 */
const atanSeries = (z, bits, alternate) => {
  const square = times(z, z, bits);
  const step = alternate ? minus(square) : square;
  let power = z;
  let sum = z;
  if (z.m === 0n) return z;
  for (let k = 3; ; k += 2) {
    power = times(power, step, bits);
    const term = overInt(power, k, bits);
    if (negligible(term, sum, bits)) return sum;
    sum = plus(sum, term, bits);
  }
};

/** `e^x`. */
const bigExp = (x, bits) => {
  const work = bits + 128;
  const twos = nearest(approximate(x) * Math.LOG2E);
  const reduced = plus(x, minus(times(ln2(work + 64), big(twos), work + 64)), work);
  // e^x = (e^(x / 2^10))^(2^10), and the series of the small power is short.
  const small = shift(reduced, -10);
  let term = ONE;
  let sum = ONE;
  for (let n = 1; ; n++) {
    term = overInt(times(term, small, work), n, work);
    if (negligible(term, sum, work)) break;
    sum = plus(sum, term, work);
  }
  for (let i = 0; i < 10; i++) sum = times(sum, sum, work);
  return shift(sum, twos);
};

/** `ln x` for a positive `x`. */
const bigLn = (x, bits) => {
  const work = bits + 128;
  const exact = big(x);
  let e = topOf(exact);
  let m = shift(exact, -e);
  if (approximate(m) > Math.SQRT2) {
    m = shift(m, -1);
    e++;
  }
  // ln m = 2 atanh((m - 1) / (m + 1)).
  const z = over(plus(m, minus(ONE), work), plus(m, ONE, work), work);
  const ln = shift(atanSeries(z, work, false), 1);
  return e === 0 ? ln : plus(ln, times(ln2(work), big(e), work), work);
};

/** `first` followed by the terms that each take `-square / divisor(j)`. */
const alternating = (first, square, divisor, bits) => {
  let term = first;
  let sum = first;
  for (let j = 1; ; j++) {
    term = minus(overInt(times(term, square, bits), divisor(j), bits));
    if (negligible(term, sum, bits)) return sum;
    sum = plus(sum, term, bits);
  }
};

/** The sine of `x` (`odd` 0) or its cosine (`odd` 1). */
const bigSinCos = (x, odd, bits) => {
  const work = bits + 128;
  let r = big(x);
  let quadrant = 0;
  if (Math.abs(x) >= 0.78) {
    // As many more bits as the whole part of x / (π/2) takes away.
    const wide = work + Math.max(topOf(r), 0) + 128;
    const halfPi = shift(pi(wide), -1);
    const quotient = over(r, halfPi, wide);
    const k = roundToInteger(quotient);
    r = cutTo(plus(r, minus(times(new Big(k, 0), halfPi, wide)), wide), work);
    quadrant = Number(BigInt.asUintN(2, k));
  }
  const square = times(r, r, work);
  const turns = (quadrant + odd) & 3;
  const value =
    (turns & 1) === 1
      ? alternating(ONE, square, (j) => (2 * j - 1) * (2 * j), work)
      : alternating(r, square, (j) => 2 * j * (2 * j + 1), work);
  return turns >= 2 ? minus(value) : value;
};

/** `a` with at most `bits` bits. */
const cutTo = (a, bits) => cut(a.m, a.e, bits);

/** The integer nearest to `a`. */
const roundToInteger = (a) => {
  if (a.e >= 0) return a.m << BigInt(a.e);
  const places = BigInt(-a.e);
  return (a.m + (1n << (places - 1n))) >> places;
};

/** `atan t` for `0 <= t <= 1`. */
const atanUnit = (t, bits) => {
  // atan t = 2 atan(t / (1 + sqrt(1 + t^2))), four times over.
  let small = t;
  for (let i = 0; i < 4; i++) {
    const square = times(small, small, bits);
    small = over(small, plus(ONE, root(plus(ONE, square, bits), bits), bits), bits);
  }
  return shift(atanSeries(small, bits, true), 4);
};

const bigAtan2 = (y, x, bits) => {
  const work = bits + 128;
  const ay = big(Math.abs(y));
  const ax = big(Math.abs(x));
  let angle =
    Math.abs(y) <= Math.abs(x)
      ? atanUnit(over(ay, ax, work), work)
      : plus(shift(pi(work), -1), minus(atanUnit(over(ax, ay, work), work)), work);
  if (x < 0) angle = plus(pi(work), minus(angle), work);
  return y < 0 ? minus(angle) : angle;
};

// Exact powers

const EXACT_BITS = 8192;

/** `base^n`, or null when it has more than `EXACT_BITS` bits. */
const integerPower = (base, n) =>
  bitLength(base) * n > EXACT_BITS ? null : base ** BigInt(n);

/** The `2^k`-th root of `n` when it is an integer, or null. */
const perfectRoot = (n, k) => {
  let value = n;
  for (let i = 0; i < k; i++) {
    const r = BigInt(Math.round(Math.sqrt(Number(value))));
    if (r * r !== value) return null;
    value = r;
  }
  return value;
};

/** `|x|`, finite and not 0, as an odd number times a power of two. */
const oddParts = (x) => {
  const exact = big(Math.abs(x));
  const zeros = bitLength(exact.m & -exact.m) - 1;
  return new Big(exact.m >> BigInt(zeros), exact.e + zeros);
};

/**
 * `ax^y` when it can be decided exactly: an integer `y`, or a result with
 * finitely many bits, which may be a midpoint that no number of bits of the
 * accurate phase tells from its neighbours. Undecided otherwise.
 */
const exactPow = (ax, y) => {
  const base = oddParts(ax);
  const power = oddParts(y);
  let n = Number(power.m) * (y < 0 ? -1 : 1);
  let odd = base.m;
  let exponent;
  if (power.e >= 0) {
    if (power.e > 62) return UNDECIDED;
    n *= pow2(power.e);
    exponent = base.e * n;
  } else {
    const k = -power.e;
    if (k > 6) return UNDECIDED;
    odd = perfectRoot(odd, k);
    if (odd === null) return UNDECIDED;
    exponent = (base.e * n) / pow2(k);
  }
  if (!Number.isSafeInteger(exponent)) return UNDECIDED;
  if (odd === 1n) return round(new Big(1n, exponent), Infinity);
  if (n < 0 && power.e < 0) return UNDECIDED;
  const whole = integerPower(odd, Math.abs(n));
  if (whole === null) return UNDECIDED;
  if (n > 0) return round(new Big(whole, exponent), Infinity);
  const bits = bitLength(whole) + 256;
  return round(shift(over(ONE, new Big(whole, 0), bits), exponent), bits - GUARD);
};

// The functions

/** `e^x`, correctly rounded. */
export const $exp = (x) => {
  if (Number.isNaN(x)) return NaN;
  if (x > 710) return Infinity;
  if (x < -746) return 0;
  if (x === 0) return 1;
  const quick = quickExp(x);
  if (quick !== UNDECIDED) return quick;
  const fast = fastExp(x);
  return fast === UNDECIDED ? ziv((bits) => bigExp(big(x), bits)) : fast;
};

/** The natural logarithm of `x`, correctly rounded. */
export const $ln = (x) => {
  if (!(x >= 0)) return NaN;
  if (x === 0) return -Infinity;
  if (x === Infinity) return Infinity;
  if (x === 1) return 0;
  const quick = roundSum(quickLn(x), second[LOW], second[BOUND]);
  if (quick !== UNDECIDED) return quick;
  const fast = fastLn(x);
  return fast === UNDECIDED ? ziv((bits) => bigLn(x, bits)) : fast;
};

/** Below it `sin x` and `tan x` round to `x`, and `cos x` to 1. */
const TRIVIAL = 2 ** -30;
const FAST_TRIG = 1e6;

const sinCos = (x, odd) => {
  if (Math.abs(x) <= FAST_TRIG) {
    const quick = roundSum(quickSinCos(x, odd), second[LOW], second[BOUND]);
    if (quick !== UNDECIDED) return quick;
    const fast = roundChecked(sinCosCore(x, odd), second[BOUND]);
    if (fast !== UNDECIDED) return fast;
  }
  return ziv((bits) => bigSinCos(x, odd, bits));
};

/** The sine of `x`, correctly rounded. */
export const $sin = (x) => {
  if (!Number.isFinite(x)) return NaN;
  return Math.abs(x) < TRIVIAL ? x : sinCos(x, 0);
};

/** The cosine of `x`, correctly rounded. */
export const $cos = (x) => {
  if (!Number.isFinite(x)) return NaN;
  return Math.abs(x) < TRIVIAL ? 1 : sinCos(x, 1);
};

/** The tangent of `x`, correctly rounded. */
export const $tan = (x) => {
  if (!Number.isFinite(x)) return NaN;
  if (Math.abs(x) < TRIVIAL) return x;
  if (Math.abs(x) <= FAST_TRIG) {
    const quick = quickTan(x);
    if (quick !== UNDECIDED) return quick;
    const fast = fastTan(x);
    if (fast !== UNDECIDED) return fast;
  }
  return ziv((bits) => over(bigSinCos(x, 0, bits), bigSinCos(x, 1, bits), bits + 128));
};

/** The angle of the point `(x, y)`, correctly rounded, signs as in C99. */
export const $atan2 = (y, x) => {
  if (Number.isNaN(x) || Number.isNaN(y)) return NaN;
  const signed = (v) => (y < 0 || Object.is(y, -0) ? -v : v);
  if (y === 0) return signed(x > 0 || Object.is(x, 0) ? 0 : Math.PI);
  if (x === 0) return signed(Math.PI / 2);
  if (Math.abs(y) === Infinity) {
    if (Math.abs(x) !== Infinity) return signed(Math.PI / 2);
    return signed(x > 0 ? Math.PI / 4 : ziv((bits) => times(pi(bits + 128), new Big(3n, -2), bits)));
  }
  if (Math.abs(x) === Infinity) return signed(x > 0 ? 0 : Math.PI);
  const fast = fastAtan2(y, x);
  return fast === UNDECIDED ? ziv((bits) => bigAtan2(y, x, bits)) : fast;
};

/** `x^y`, correctly rounded, special cases as in C99. */
export const $pow = (x, y) => {
  if (y === 0 || x === 1) return 1;
  if (Number.isNaN(x) || Number.isNaN(y)) return NaN;
  const whole = Number.isInteger(y);
  const odd = whole && Math.abs(y % 2) === 1;
  if (x === 0) {
    if (y < 0) return odd ? 1 / x : Infinity;
    return odd ? x : 0;
  }
  const ax = Math.abs(x);
  if (Math.abs(y) === Infinity) {
    if (ax === 1) return 1;
    return ax < 1 === y > 0 ? 0 : Infinity;
  }
  const sign = x < 0 && odd ? -1 : 1;
  if (ax === Infinity) return sign * (y > 0 ? Infinity : 0);
  if (x < 0 && !whole) return NaN;
  // One operation of the host, which IEEE 754 rounds correctly.
  if (y === 1) return x;
  if (y === 2) return x * x;
  if (y === -1) return 1 / x;
  if (y === 0.5) return Math.sqrt(x);
  const log2 = y * Math.log2(ax);
  if (log2 > 1100) return sign * Infinity;
  if (log2 < -1200) return sign * 0;
  let value = fastPow(ax, y);
  if (value === UNDECIDED) value = exactPow(ax, y);
  if (value === UNDECIDED) {
    value = ziv((bits) => {
      const work = bits + 192;
      return bigExp(times(bigLn(ax, work), big(y), work), bits);
    });
  }
  return sign * value;
};
