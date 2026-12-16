// The core of the JS runtime: values, counts of handles, panics, checked
// arithmetic and calls of function values. Generated code and every kernel
// file import it. docs/plan/js-backend.md is the contract it implements.
//
// It imports nothing. What other runtime files add to it (equality, the
// scheduler) they keep in their own files.

// Markers

/** A kernel that waits returns it; the caller yields (js-backend.md §5). */
export const $P = Symbol("pending");
/** A bounced tail call returns it, and `$bounce` makes the call (D-2282). */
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
const NO_ARGUMENTS = [];
/**
 * A nominal descriptor: the type's printed name and its module path. It is
 * also the whole descriptor of a type without arguments.
 */
export class $Nominal extends $Desc {
  constructor(s, m) {
    super(null, NO_ARGUMENTS);
    this.n = this;
    this.s = s;
    this.m = m;
  }
}

// Cases of a property (§10.12, D-2263)

/**
 * The case of a property that the running fiber belongs to, or null. It is a
 * field of a constant object, as `state` below is, so a program without
 * properties pays nothing for the tests of it.
 */
export const $world = { current: null };

// Handles and counts (js-backend.md §6)

/**
 * `handles`: whether a handle was ever made. Until then no value is flagged,
 * so nothing looks for flags. It is a field of a constant object, not a
 * `let`: V8 takes such a field for a constant until it changes, so the
 * checks cost nothing in a program without handles.
 */
const state = { handles: false };

/** The base of every handle: one count, and `$free` at zero. */
export class $Handle {
  /** `isSeen` is false for one that the program cannot get. */
  constructor(isSeen = true) {
    this.h = 1;
    /** The case of a property that made it, or null (D-2055). */
    this.made = $world.current;
    if (isSeen) state.handles = true;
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
  state.handles && (typeof x === "object" ? x !== null && x.h > 0 : typeof x === "function" && x.h > 0);

/** One reference more to `x`, which it returns. */
export const $dup = (x) => {
  if (state.handles && x !== undefined && x.h > 0) x.h++;
  return x;
};

/** One reference less to `x`; releases it at zero. */
export const $drop = (x) => {
  if (state.handles && x !== undefined && x.h > 0 && --x.h === 0) {
    // An assignment, which cannot fail: a call may find the stack full, and
    // then the next release finds `x` here.
    dying[dying.length] = x;
    if (!releasing) release();
  }
};

/**
 * Values at zero that are still to be released. A release adds the parts
 * here instead of recurring, so a deep value needs no stack.
 */
const dying = [];
let releasing = false;

const release = () => {
  // Nothing below may meet a full stack: it would end a value in part.
  $room();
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

/** Releases what a full stack left. The scheduler calls it between fibers. */
export const $settle = () => {
  if (dying.length > 0 && !releasing) release();
};

/**
 * Throws the host's error of a full stack now when the stack has no room for
 * the few calls of a kernel, so that a kernel that has passed it can change
 * state in several steps (D-2277).
 */
export const $room = () => {
  try {
    probe(10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
  } catch {
    // The host's own error names the last few calls, which are all probes.
    throw new RangeError("Maximum call stack size exceeded");
  }
};
/** Ten calls with many arguments take about 3 KiB, at a third of the cost of small frames. */
const probe = (n, a, b, c, d, e, f, g, h, i, j, k, l, m, o, p, q, r, s, t, u, v, w, x, y) =>
  n === 0 ? a : probe(n - 1, b, c, d, e, f, g, h, i, j, k, l, m, o, p, q, r, s, t, u, v, w, x, y, a) + 1;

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
  if (state.handles) {
    let any = false;
    $parts(x, (y) => {
      if ($flagged(y)) any = true;
    });
    if (any) x.h = 1;
  }
  return x;
};

/** `$f` of an object of which only these parts may be flagged. */
export const $f1 = (x, a) => {
  if (state.handles && $flagged(a)) x.h = 1;
  return x;
};
export const $f2 = (x, a, b) => {
  if (state.handles && ($flagged(a) || $flagged(b))) x.h = 1;
  return x;
};
export const $f3 = (x, a, b, c) => {
  if (state.handles && ($flagged(a) || $flagged(b) || $flagged(c))) x.h = 1;
  return x;
};
export const $f4 = (x, a, b, c, d) => {
  if (state.handles && ($flagged(a) || $flagged(b) || $flagged(c) || $flagged(d))) x.h = 1;
  return x;
};

/**
 * Flags the new function value `f` when one of its captures `c` is flagged,
 * and returns it.
 */
export const $fc = (f, c) => {
  if (state.handles && c.some($flagged)) {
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
  throw new $Panic(text, location === undefined ? "<unknown location>" : location);
};

/**
 * Whether the engine threw `e` because its stack is full (D-2277): a
 * `RangeError` in V8 and JavaScriptCore, an `InternalError` in SpiderMonkey.
 * Little of the stack is free here, too little to compile a regular expression.
 */
export const $isStackOverflow = (e) =>
  (e instanceof RangeError && e.message.includes("call stack")) ||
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

/**
 * The bounced call: the function, its number of arguments, and the arguments.
 * Up to four have fields of their own, so that a bounce allocates nothing. More
 * are an array in `a`, and then `n` is -1.
 */
const tail = { f: null, n: 0, a: undefined, b: undefined, c: undefined, d: undefined };

/** Leaves the call of `f` to the caller: `return $tail1(f, x)` (D-2282). */
export const $tail0 = (f) => {
  tail.f = f;
  tail.n = 0;
  return $T;
};
export const $tail1 = (f, a) => {
  tail.f = f;
  tail.n = 1;
  tail.a = a;
  return $T;
};
export const $tail2 = (f, a, b) => {
  tail.f = f;
  tail.n = 2;
  tail.a = a;
  tail.b = b;
  return $T;
};
export const $tail3 = (f, a, b, c) => {
  tail.f = f;
  tail.n = 3;
  tail.a = a;
  tail.b = b;
  tail.c = c;
  return $T;
};
export const $tail4 = (f, a, b, c, d) => {
  tail.f = f;
  tail.n = 4;
  tail.a = a;
  tail.b = b;
  tail.c = c;
  tail.d = d;
  return $T;
};
export const $tailN = (f, ...a) => {
  tail.f = f;
  tail.n = -1;
  tail.a = a;
  return $T;
};

/** Calls `f` with the arguments of the bounced call, which it forgets. */
const jump = (f) => {
  const { n, a, b, c, d } = tail;
  tail.f = null;
  tail.a = undefined;
  if (n === 1) return f(a);
  tail.b = undefined;
  if (n === 2) return f(a, b);
  tail.c = undefined;
  if (n === 3) return f(a, b, c);
  tail.d = undefined;
  if (n === 4) return f(a, b, c, d);
  return n === 0 ? f() : f(...a);
};

/** Runs the bounced call until one returns a value. */
export const $bounce = () => {
  let r;
  do r = jump(tail.f);
  while (r === $T);
  return r;
};

/** `$bounce` in a function that may suspend. */
export function* $bounceS() {
  let r;
  do {
    const { f } = tail;
    r = f.g === undefined ? jump(f) : yield* jump(f.g);
  } while (r === $T);
  return r;
}

/**
 * Calls of a function value from a kernel. It must not suspend. A call takes
 * the function over, as it takes its arguments, and a kernel only borrows it,
 * so these count it first.
 */
export const $call0 = (f) => {
  const r = $dup(f)();
  return r === $T ? $bounce() : r;
};
export const $call1 = (f, x) => {
  const r = $dup(f)(x);
  return r === $T ? $bounce() : r;
};
export const $call2 = (f, x, y) => {
  const r = $dup(f)(x, y);
  return r === $T ? $bounce() : r;
};
export const $call3 = (f, x, y, z) => {
  const r = $dup(f)(x, y, z);
  return r === $T ? $bounce() : r;
};

/** A call of a function value that may suspend, from runtime code. */
export function* $callS(f, ...a) {
  $dup(f);
  const r = f.g === undefined ? f(...a) : yield* f.g(...a);
  return r === $T ? yield* $bounceS() : r;
}
