// The core of the JS runtime: values, counts of handles, panics, checked
// arithmetic and calls of function values. Generated code and every kernel
// file import it. docs/plan/js-backend.md is the contract it implements.
//
// It imports nothing. What other runtime files add to it (equality, the
// scheduler) they keep in their own files.

// Markers

/** A kernel that waits returns it; the caller yields (js-backend.md §5). */
export const $P = Symbol("pending");
/** A bounced tail call returns it; `$t` holds the call (D-2282). */
export const $T = Symbol("tail");

// Types with constructors

/**
 * The layout of a declared type, which equality, hashing and debug text
 * read: the module path, the type's name, the constructors and the type's
 * `@std_hooks` or null. A constructor is `{ n, f, s }`: its name, its field
 * names or null when they have none, and one letter per field: `v` a uniform
 * value, `i` a number that is an integer, `l` a BigInt, `b` a Bool, `f` a
 * Float, `s` an F32.
 */
export const $layout = (m, n, k, x) => ({ m, n, k, x: x === undefined ? null : x });

/** Gives the class `c` of a declared type its layout. */
export const $type = (c, l) => {
  c.prototype.$l = l;
  return c;
};

export class $Option {
  constructor(t, f0) {
    this.t = t;
    this.f0 = f0;
  }
}
$type($Option, $layout("", "Option", [{ n: "Some", f: null, s: "v" }, { n: "None", f: null, s: "" }]));
export const $None = new $Option(1, undefined);
export const $some = (v) => new $Option(0, v);

export class $Result {
  constructor(t, f0) {
    this.t = t;
    this.f0 = f0;
  }
}
$type($Result, $layout("", "Result", [{ n: "Ok", f: null, s: "v" }, { n: "Err", f: null, s: "v" }]));
export const $ok = (v) => new $Result(0, v);
export const $err = (v) => new $Result(1, v);
/** `Err(Nil)`, shared. */
export const $ErrNil = new $Result(1, undefined);

export class $Order {
  constructor(t) {
    this.t = t;
  }
}
$type(
  $Order,
  $layout("", "Order", [
    { n: "Less", f: null, s: "" },
    { n: "Equal", f: null, s: "" },
    { n: "Greater", f: null, s: "" },
  ]),
);
export const $Less = new $Order(0);
export const $Equal = new $Order(1);
export const $Greater = new $Order(2);
/** The `Order` of a number below, at or above zero. */
export const $order = (n) => (n < 0 ? $Less : n > 0 ? $Greater : $Equal);

// Boxes of the two float types in generic positions (D-2264)

export class $Float {
  constructor(v) {
    this.v = v;
  }
}
export class $F32 {
  constructor(v) {
    this.v = v;
  }
}

// Tuples

export class $T2 {
  constructor(f0, f1) {
    this.f0 = f0;
    this.f1 = f1;
  }
}
export class $T3 {
  constructor(f0, f1, f2) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
  }
}
export class $T4 {
  constructor(f0, f1, f2, f3) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
  }
}
export class $T5 {
  constructor(f0, f1, f2, f3, f4) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
    this.f4 = f4;
  }
}
export class $T6 {
  constructor(f0, f1, f2, f3, f4, f5) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
    this.f4 = f4;
    this.f5 = f5;
  }
}
export class $T7 {
  constructor(f0, f1, f2, f3, f4, f5, f6) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
    this.f4 = f4;
    this.f5 = f5;
    this.f6 = f6;
  }
}
export class $T8 {
  constructor(f0, f1, f2, f3, f4, f5, f6, f7) {
    this.f0 = f0;
    this.f1 = f1;
    this.f2 = f2;
    this.f3 = f3;
    this.f4 = f4;
    this.f5 = f5;
    this.f6 = f6;
    this.f7 = f7;
  }
}
/** A tuple of more than 8 elements, in the array `a`. */
export class $TN {
  constructor(a) {
    this.a = a;
  }
}
for (const [n, c] of [$T2, $T3, $T4, $T5, $T6, $T7, $T8].entries()) c.prototype.$n = n + 2;

// `dyn` values and type descriptors

/** A `dyn` value: its dictionary and the value inside. */
export class $Dyn {
  constructor(d, v) {
    this.d = d;
    this.v = v;
  }
}
/** A type descriptor: the nominal one and those of the type arguments. */
export class $Desc {
  constructor(n, a) {
    this.n = n;
    this.a = a;
  }
}
/** A nominal descriptor: the type's printed name and its module path. */
export class $Nominal {
  constructor(n, m) {
    this.n = n;
    this.m = m;
  }
}

// Handles and counts (js-backend.md §6)

/**
 * Whether a handle was ever made. Until then no value is flagged, so
 * nothing looks for flags.
 */
export let $handles = false;

/** The base of every handle: one count, and `$free` at zero. */
export class $Handle {
  constructor() {
    this.h = 1;
    $handles = true;
  }
  /** Ends the handle. A subclass closes what it stands for. */
  $free() {}
}

/**
 * A handle of a package's external type (§12.5.3): the foreign value, the
 * type's name and its drop function or null.
 */
export class $Ext extends $Handle {
  constructor(v, n, drop) {
    super();
    this.v = v;
    this.n = n;
    this.drop = drop;
  }
  $free() {
    const { v, drop } = this;
    if (drop === null || v === null || v === undefined) return;
    drop(v);
  }
}

/** Whether `x` holds a handle and is counted. */
export const $flagged = (x) =>
  $handles && (typeof x === "object" ? x !== null && x.h > 0 : typeof x === "function" && x.h > 0);

/** One reference more to `x`, which it returns. */
export const $dup = (x) => {
  if ($handles && x !== undefined && x.h > 0) x.h++;
  return x;
};

/** One reference less to `x`; releases it at zero. */
export const $drop = (x) => {
  if ($handles && x !== undefined && x.h > 0 && --x.h === 0) release(x);
};

/**
 * Values at zero that are still to be released. A release adds the parts
 * here instead of recurring, so a deep value needs no stack.
 */
const dying = [];
let releasing = false;

const release = (x) => {
  dying.push(x);
  if (releasing) return;
  releasing = true;
  try {
    while (dying.length > 0) {
      const y = dying.pop();
      if (y.$free !== undefined) y.$free();
      else $parts(y, $drop);
    }
  } finally {
    releasing = false;
  }
};

/**
 * Calls `f` on each part of `x`, a value that is no handle. A collection's
 * class has a method `$parts(f)`, and a function value that captured a
 * flagged value has its captures in `c`.
 */
export const $parts = (x, f) => {
  if (typeof x === "function") {
    for (const y of x.c) f(y);
  } else if (x.$parts !== undefined) {
    x.$parts(f);
  } else {
    for (const k in x) {
      if (k === "h" || k === "t") continue;
      const y = x[k];
      if (k === "a" && Array.isArray(y)) for (const z of y) f(z);
      else f(y);
    }
  }
};

/**
 * Flags the new object `x` when a part of it is flagged, and returns it. It
 * takes the parts over, so it counts nothing.
 */
export const $f = (x) => {
  if ($handles) {
    let any = false;
    $parts(x, (y) => {
      if ($flagged(y)) any = true;
    });
    if (any) x.h = 1;
  }
  return x;
};

/**
 * Flags the new function value `f` when one of its captures `c` is flagged,
 * and returns it.
 */
export const $fc = (f, c) => {
  if ($handles && c.some($flagged)) {
    f.h = 1;
    f.c = c;
  }
  return f;
};

// Panics (js-backend.md §7)

/** A panic's kinds, by the numbers of the native runtime. */
export const $messages = [
  "explicit panic",
  "not implemented",
  "integer overflow",
  "division by zero",
  "assertion failed",
  "`let assert` pattern did not match",
  "stack overflow",
  "equality or hashing reached a function value or a handle",
  "shift amount out of range",
];

/**
 * Whether a panic keeps the host's stack for the report (D-2280). An
 * object, so that the host module can set it before the program starts.
 */
export const $config = { backtrace: false };

/** A panic under way. It is no `Error`: making one walks the stack. */
export class $Panic {
  constructor(message, location) {
    this.message = message;
    this.location = location;
    this.stack = $config.backtrace ? new Error().stack : null;
  }
}

/** A cancellation under way, which only the runtime throws. */
export class $Cancel {}

/** Raises the panic `kind` at `location`, with a message or undefined. */
export const $panic = (kind, message, location) => {
  const base = $messages[kind];
  const text = message === undefined ? base : kind === 1 ? `${base}: ${message}` : message;
  throw new $Panic(text, location);
};

/**
 * Whether the engine threw `e` because its stack is full (D-2277): a
 * `RangeError` in V8 and JavaScriptCore, an `InternalError` in SpiderMonkey.
 */
export const $isStackOverflow = (e) =>
  (e instanceof RangeError && /call stack/i.test(e.message)) ||
  (typeof InternalError === "function" && e instanceof InternalError);

// Checked arithmetic (js-backend.md §4)

const MAX = Number.MAX_SAFE_INTEGER;

/** `t`, the sum, difference or product of two `Int`s, if it is one. */
export const $ck = (t, location) => {
  if (t > MAX || t < -MAX) $panic(2, undefined, location);
  return t;
};

/** `t` if it is in `lo..=hi`, the range of a sized integer. */
export const $cr = (t, lo, hi, location) => {
  if (t < lo || t > hi) $panic(2, undefined, location);
  return t;
};

/** `t` if it is an `I64`. */
export const $ckI64 = (t, location) => {
  if (BigInt.asIntN(64, t) !== t) $panic(2, undefined, location);
  return t;
};

/** `t` if it is a `U64`. */
export const $ckU64 = (t, location) => {
  if (BigInt.asUintN(64, t) !== t) $panic(2, undefined, location);
  return t;
};

/** `a / b` on integers that are numbers, toward zero. */
export const $div = (a, b, location) => {
  if (b === 0) $panic(3, undefined, location);
  return (a - (a % b)) / b + 0;
};

/** `a % b` on integers that are numbers, with the sign of `a`. */
export const $rem = (a, b, location) => {
  if (b === 0) $panic(3, undefined, location);
  return (a % b) + 0;
};

/** `a / b` on BigInts. */
export const $divB = (a, b, location) => {
  if (b === 0n) $panic(3, undefined, location);
  return a / b;
};

/** `a % b` on BigInts. */
export const $remB = (a, b, location) => {
  if (b === 0n) $panic(3, undefined, location);
  return a % b;
};

// Calls of function values (js-backend.md §5)

/** The bounced call: the function and its arguments. */
export const $t = { f: null, a: null };

/** Runs the bounced call until one returns a value. */
export const $bounce = () => {
  let r;
  do {
    const { f, a } = $t;
    $t.f = null;
    $t.a = null;
    r = f(...a);
  } while (r === $T);
  return r;
};

/** `$bounce` in a function that may suspend. */
export function* $bounceS() {
  let r;
  do {
    const { f, a } = $t;
    $t.f = null;
    $t.a = null;
    r = f.g === undefined ? f(...a) : yield* f.g(...a);
  } while (r === $T);
  return r;
}

/** Calls of a function value from a kernel. It must not suspend. */
export const $call0 = (f) => {
  const r = f();
  return r === $T ? $bounce() : r;
};
export const $call1 = (f, x) => {
  const r = f(x);
  return r === $T ? $bounce() : r;
};
export const $call2 = (f, x, y) => {
  const r = f(x, y);
  return r === $T ? $bounce() : r;
};
export const $call3 = (f, x, y, z) => {
  const r = f(x, y, z);
  return r === $T ? $bounce() : r;
};

/** A call of a function value that may suspend, from runtime code. */
export function* $callS(f, ...a) {
  const r = f.g === undefined ? f(...a) : yield* f.g(...a);
  return r === $T ? yield* $bounceS() : r;
}
