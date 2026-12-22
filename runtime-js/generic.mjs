// The operations on every value: `==`, hashing and debug text (§3.13). They
// read a value's parts through its class's layout (js-backend.md §3).
//
// A collection takes part through three methods of its class, so this file
// imports none of them:
//
// - `$equal(other, equal, depth)` compares with a value of the same type. It
//   returns 0 when they are equal, or the first answer of
//   `equal(a, b, depth)`, which compares two parts, that is not 0.
// - `$hash(h)` writes into the hasher `h`.
// - `$debug(p)` writes into the printer `p`.
//
// No walk needs a stack as deep as the value: native has no such limit, and
// nothing in the language says that a long chain cannot be compared.

import {
  $call1, $call2, $Desc, $drop, $dup, $Dyn, $F32, $flagged, $Float, $Handle, $panic,
} from "./rt.mjs";
import { $hashing, $hashInt, $HashState, $hashString, $high } from "./hash.mjs";
import { $textF32, $textFloat } from "./num.mjs";

/** The names of the fields, for the few types with more than 4 of them. */
const FIELDS = Array.from({ length: 64 }, (_, i) => `f${i}`);
const fieldName = (i) => (i < 64 ? FIELDS[i] : `f${i}`);

// The kinds of a field, as the characters of a layout.
const FLOAT = 102; // "f"
const SINGLE = 115; // "s"
const VALUE = 118; // "v"
const BOOL = 98; // "b"

/** The innermost of `dyn` values inside each other, which is the value (D-604). */
const innermost = (x) => {
  while (x.v instanceof $Dyn) x = x.v;
  return x;
};

/** The panic of `==` and hashing at a function value or a handle (D-233). */
const reached = (location) => $panic(7, undefined, location);

// Equality

const SAME = 0;
const DIFFERENT = 1;
const REACHED = 2;

/**
 * How deep `equal` recurs. Deeper pairs go to `later`, which `run` takes up
 * once the stack is empty again.
 */
const DEPTH = 100;

/** The pairs set aside, in the order in which they come in the values. */
let later = null;

/** The answer when `b` is not of `a`'s kind: a function or a handle panics. */
const unlike = (b) =>
  typeof b === "function" || (typeof b === "object" && b instanceof $Handle) ? REACHED : DIFFERENT;

/** Compares two fields, whose kind is the character `kind` of a layout. */
const field = (a, b, kind, depth) => {
  if (kind === VALUE) return equal(a, b, depth);
  if (a === b) return SAME;
  return a !== a && b !== b ? SAME : DIFFERENT;
};

/** Compares two values of one type. */
const equal = (a, b, depth) => {
  if (typeof a !== "object") {
    if (typeof a === "function") return REACHED;
    return a === b ? SAME : unlike(b);
  }
  if (typeof b !== "object") return a instanceof $Handle ? REACHED : unlike(b);
  if (depth > DEPTH) {
    if (later === null) later = [];
    later.push(a, b);
    return SAME;
  }
  const layout = a.$l;
  if (layout !== undefined) {
    if (b.$l !== layout) return unlike(b);
    if (layout.x !== null) return hooked(layout.x, a, b);
    const tag = a.t;
    if (b.t !== tag) return DIFFERENT;
    const kinds = layout.k[tag].s;
    const n = kinds.length;
    let r = SAME;
    if (n > 0) r = field(a.f0, b.f0, kinds.charCodeAt(0), depth + 1);
    if (n > 1 && r === SAME) r = field(a.f1, b.f1, kinds.charCodeAt(1), depth + 1);
    if (n > 2 && r === SAME) r = field(a.f2, b.f2, kinds.charCodeAt(2), depth + 1);
    if (n > 3 && r === SAME) r = field(a.f3, b.f3, kinds.charCodeAt(3), depth + 1);
    for (let i = 4; i < n && r === SAME; i++) {
      const f = fieldName(i);
      r = field(a[f], b[f], kinds.charCodeAt(i), depth + 1);
    }
    return r;
  }
  const arity = a.$n;
  if (arity !== undefined) {
    let r = equal(a.f0, b.f0, depth + 1);
    if (r === SAME) r = equal(a.f1, b.f1, depth + 1);
    if (arity > 2 && r === SAME) r = equal(a.f2, b.f2, depth + 1);
    if (arity > 3 && r === SAME) r = equal(a.f3, b.f3, depth + 1);
    for (let i = 4; i < arity && r === SAME; i++) {
      const f = fieldName(i);
      r = equal(a[f], b[f], depth + 1);
    }
    return r;
  }
  if (a instanceof $Float || a instanceof $F32) {
    const x = a.v;
    const y = b.v;
    return x === y || (x !== x && y !== y) ? SAME : DIFFERENT;
  }
  if (a instanceof $Handle || b instanceof $Handle) return REACHED;
  if (a.$equal !== undefined) return a.$equal(b, equal, depth + 1);
  if (a instanceof $Dyn) {
    const x = innermost(a);
    const y = innermost(b);
    // The descriptors first, so values of different types never meet.
    return descriptors(x.d.d, y.d.d) ? equal(x.v, y.v, depth + 1) : DIFFERENT;
  }
  if (a instanceof $Desc) return descriptors(a, b) ? SAME : DIFFERENT;
  return elements(a.a, b.a, depth + 1);
};

/** Compares the elements of two tuples of more than 8. */
const elements = (a, b, depth) => {
  let r = SAME;
  for (let i = 0; i < a.length && r === SAME; i++) r = equal(a[i], b[i], depth);
  return r;
};

/** Calls the `equal` hook of a type (D-342). */
const hooked = (hooks, a, b) => ($call2(hooks[0], $dup(a), $dup(b)) ? SAME : DIFFERENT);

/**
 * Whether two type descriptors name the same type (D-530). A descriptor is
 * as deep as its type is written, so this recurs.
 */
const descriptors = (a, b) => {
  if (a === b) return true;
  const x = a.n;
  const y = b.n;
  if (x !== y && (x.s !== y.s || x.m !== y.m)) return false;
  return a.a.length === b.a.length && a.a.every((part, i) => descriptors(part, b.a[i]));
};

/**
 * Compares two values of any depth. A pair that was set aside comes before
 * everything that was compared after it, so what it gives counts first: `==`
 * stops at the first difference, and panics only when it reaches a function
 * before one.
 */
const run = (a, b) => {
  const outer = later;
  later = null;
  try {
    let r = equal(a, b, 0);
    if (later === null) return r;
    // Pairs and answers still to look at, the next one last.
    const stack = [];
    for (;;) {
      if (r !== SAME) stack.push(null, r);
      if (later !== null) {
        for (let i = later.length - 2; i >= 0; i -= 2) stack.push(later[i + 1], later[i]);
        later = null;
      }
      if (stack.length === 0) return SAME;
      const x = stack.pop();
      const y = stack.pop();
      if (y === null) return x;
      r = equal(x, y, 0);
    }
  } finally {
    later = outer;
  }
};

/**
 * `a == b` for two values of one type. It panics at `location` when it
 * reaches a function value or a handle before a difference.
 */
export const $equal = (a, b, location) => {
  if (typeof a !== "object" && typeof a !== "function" && typeof b !== "function") return a === b;
  const r = run(a, b);
  if (r === REACHED) reached(location);
  return r === SAME;
};

// Hashing

// Markers in a hasher's schedule, next to the values.
const OPEN = { does: "open" };
const CLOSE_KEY = { does: "close key" };
const CLOSE_VALUE = { does: "close value" };
const CLOSE_ELEMENT = { does: "close element" };
const CLOSE_GROUP = { does: "close group" };

const floats = new Float64Array(1);
const floatWords = new Int32Array(floats.buffer);

/** The hash of a value under way: its state, and the parts still to hash. */
class Hasher extends $HashState {
  constructor(key) {
    super(key);
    /** The parts scheduled by the value being written, in order. */
    this.pending = [];
    /** The states and sums set aside by groups, innermost last. */
    this.saved = [];
    /** The sum of the innermost open group, and the hash of its last key. */
    this.sum = 0;
    this.last = 0;
    /** Values of `hash` hooks that are counted, to be released. */
    this.owned = null;
  }

  /** Writes an integer that is a number. */
  int(n) {
    this.word(n | 0);
    this.word($high(n));
  }

  /** Writes a number as its bits, one form for every NaN and for both zeros. */
  float(x) {
    floats[0] = x !== x ? NaN : x === 0 ? 0 : x;
    this.word(floatWords[0]);
    this.word(floatWords[1]);
  }

  /** Writes a `BigInt` of at most 64 bits. */
  big(n) {
    this.word(Number(BigInt.asIntN(32, n)));
    this.word(Number(BigInt.asIntN(32, n >> 32n)));
  }

  /** Writes the part `x`, or schedules it when it has parts of its own. */
  push(x) {
    switch (typeof x) {
      case "number":
        this.int(x);
        break;
      case "string":
        this.word($hashString(x, this.key));
        break;
      case "boolean":
        this.word(x ? 1 : 0);
        break;
      case "undefined":
        this.word(2);
        break;
      case "bigint":
        this.big(x);
        break;
      default:
        this.pending.push(x);
    }
  }

  /**
   * Schedules entries whose order must not count: `each` calls its argument
   * with every key and value, or with every element. Each is hashed on its
   * own, and the sum of the hashes is written.
   */
  group(each, isMap) {
    const { pending } = this;
    pending.push(OPEN, null);
    each((key, value) => {
      pending.push(OPEN, key);
      if (isMap) pending.push(CLOSE_KEY, OPEN, value, CLOSE_VALUE);
      else pending.push(CLOSE_ELEMENT);
    });
    pending.push(CLOSE_GROUP);
  }

  /** Sets the state aside and starts one for a part on its own. */
  open() {
    this.saved.push(this.v0, this.v1, this.v2, this.v3, this.sum, this.last);
    this.reset();
    this.sum = 0;
    this.last = 0;
  }

  /** Takes the state back that `open` set aside. */
  restore() {
    const { saved } = this;
    this.last = saved.pop();
    this.sum = saved.pop();
    this.v3 = saved.pop();
    this.v2 = saved.pop();
    this.v1 = saved.pop();
    this.v0 = saved.pop();
  }

  /** Does what a marker that closes something says. */
  close(task) {
    const hash = task === CLOSE_GROUP ? this.sum : this.finish();
    this.restore();
    if (task === CLOSE_GROUP) {
      this.word(hash);
    } else if (task === CLOSE_KEY) {
      this.last = hash;
    } else if (task === CLOSE_ELEMENT) {
      this.sum = (this.sum + hash) | 0;
    } else {
      // The key and the value go into one hash, so that two entries that
      // swap their values change the sum.
      const { last } = this;
      this.open();
      this.word(last);
      this.word(hash);
      const entry = this.finish();
      this.restore();
      this.sum = (this.sum + entry) | 0;
    }
  }

  /** Writes one level of `x`, an object or a function. */
  step(x) {
    if (typeof x === "function" || x instanceof $Handle) reached(undefined);
    const layout = x.$l;
    const arity = x.$n;
    if (layout !== undefined) {
      if (layout.x !== null) {
        // Values that the `equal` hook equates must hash alike, whatever
        // their constructors, so only the hook's value counts (D-584).
        const key = $call1(layout.x[1], $dup(x));
        if ($flagged(key)) (this.owned ??= []).push(key);
        this.push(key);
        return;
      }
      const tag = x.t;
      const kinds = layout.k[tag].s;
      this.word(tag);
      for (let i = 0; i < kinds.length; i++) {
        const part = i === 0 ? x.f0 : i === 1 ? x.f1 : i === 2 ? x.f2 : x[fieldName(i)];
        const kind = kinds.charCodeAt(i);
        if (kind === FLOAT || kind === SINGLE) this.float(part);
        else this.push(part);
      }
    } else if (arity !== undefined) {
      this.push(x.f0);
      this.push(x.f1);
      if (arity > 2) this.push(x.f2);
      for (let i = 3; i < arity; i++) this.push(x[fieldName(i)]);
    } else if (x instanceof $Float || x instanceof $F32) {
      this.float(x.v);
    } else if (x.$hash !== undefined) {
      x.$hash(this);
    } else if (x instanceof $Dyn) {
      const { d, v } = innermost(x);
      this.descriptor(d.d);
      this.push(v);
    } else if (x instanceof $Desc) {
      this.descriptor(x);
    } else {
      for (const part of x.a) this.push(part);
    }
  }

  /** Writes a type descriptor. */
  descriptor(x) {
    this.word($hashString(x.n.m, this.key));
    this.word($hashString(x.n.s, this.key));
    this.word(x.a.length);
    for (const part of x.a) this.descriptor(part);
  }

  /** The hash of `x`. */
  walk(x) {
    this.push(x);
    const { pending } = this;
    // The parts still to hash, the next one last.
    const stack = [];
    for (;;) {
      while (pending.length > 0) stack.push(pending.pop());
      if (stack.length === 0) return this.finish();
      const task = stack.pop();
      if (task === OPEN) {
        this.open();
        const part = stack.pop();
        if (part !== null) this.push(part);
      } else if (
        task === CLOSE_KEY || task === CLOSE_VALUE || task === CLOSE_ELEMENT || task === CLOSE_GROUP
      ) {
        this.close(task);
      } else {
        this.step(task);
      }
    }
  }
}

/**
 * The hash of `x` under `key`, 32 bits with a sign. Equal values have equal
 * hashes. It panics at no location when it reaches a function value or a
 * handle, as native does.
 */
export const $hashUnder = (x, key) => {
  if (typeof x === "string") return $hashString(x, key);
  if (typeof x === "number") return $hashInt(x, key);
  const h = new Hasher(key);
  try {
    return h.walk(x);
  } finally {
    if (h.owned !== null) for (const y of h.owned) $drop(y);
  }
};

/** The hash of `x` under the running code's key. */
export const $hash = (x) => $hashUnder(x, $hashing.key);

// Text

/**
 * Compares two strings by their code points, which is `String`'s order and
 * the order of their UTF-8 bytes. JS compares UTF-16 units, where a surrogate
 * is below U+E000 to U+FFFF. Negative, zero or positive.
 */
export const $compareText = (a, b) => {
  if (a === b) return 0;
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const x = a.charCodeAt(i);
    const y = b.charCodeAt(i);
    if (x !== y) {
      // Two units of which one is a surrogate: that one is the greater,
      // unless the other is below the surrogates.
      if (x >= 0xd800 && y >= 0xd800 && x < 0xe000 !== y < 0xe000) return y - x;
      return x - y;
    }
  }
  return a.length - b.length;
};

const ESCAPES = {
  '"': '\\"',
  "\\": "\\\\",
  "\n": "\\n",
  "\t": "\\t",
  "\r": "\\r",
  "{": "\\{",
};
const escaped = /["\\{\x00-\x1f\x7f-\x9f]/;
const everyEscaped = /["\\{\x00-\x1f\x7f-\x9f]/g;
const escapeOf = (c) => ESCAPES[c] ?? `\\u{${c.charCodeAt(0).toString(16)}}`;

/** The debug text of a string: a literal that reads back as it (D-531). */
export const $debugString = (s) =>
  escaped.test(s) ? `"${s.replace(everyEscaped, escapeOf)}"` : `"${s}"`;

// The kinds of piece in a printer's schedule.
const TEXT = 0;
const PART = 1;
const OPEN_GROUP = 2;
const OPEN_ITEM = 3;
const CLOSE_ITEM = 4;
const CLOSE_SORTED = 5;

/** The text of a value under way. */
class Printer {
  constructor() {
    /** What the value being printed wrote: a kind and its operand, in turn. */
    this.pending = [];
  }

  /** Writes fixed text. */
  text(s) {
    this.pending.push(TEXT, s);
  }

  /** Writes the debug text of the part `x`. */
  value(x) {
    this.pending.push(PART, x);
  }

  /** Writes `n` parts separated by `, `; `part` gives each. */
  separated(n, part) {
    for (let i = 0; i < n; i++) {
      if (i > 0) this.text(", ");
      this.value(part(i));
    }
  }

  /**
   * Writes entries in the order of their text, so that the text is the same
   * on every run (D-344): `each` calls its argument with every key and
   * value, printed as a pair, or with every element.
   */
  sorted(each, isMap) {
    const { pending } = this;
    pending.push(OPEN_GROUP, null);
    each((key, value) => {
      pending.push(OPEN_ITEM, null);
      if (isMap) pending.push(TEXT, "(", PART, key, TEXT, ", ", PART, value, TEXT, ")");
      else pending.push(PART, key);
      pending.push(CLOSE_ITEM, null);
    });
    pending.push(CLOSE_SORTED, null);
  }

  /** Writes one level of `x`. */
  step(x) {
    if (typeof x !== "object") {
      this.text(scalar(x));
      return;
    }
    const layout = x.$l;
    if (layout !== undefined) {
      // A type with hooks prints what its `debug` gives, as it is (D-345).
      if (layout.x !== null) this.text($call1(layout.x[2], $dup(x)));
      else this.constructed(x, layout.k[x.t]);
    } else if (x.$n !== undefined) {
      this.text("(");
      this.separated(x.$n, (i) => x[fieldName(i)]);
      this.text(")");
    } else if (x instanceof $Float) {
      this.text($textFloat(x.v));
    } else if (x instanceof $F32) {
      this.text($textF32(x.v));
    } else if (x instanceof $Handle) {
      this.text(`<${x.$name ?? x.n}>`);
    } else if (x.$debug !== undefined) {
      x.$debug(this);
    } else if (x instanceof $Dyn) {
      this.value(x.v);
    } else {
      this.text("(");
      this.separated(x.a.length, (i) => x.a[i]);
      this.text(")");
    }
  }

  /** Writes `None`, `Some(3)` or `Point { x: 1, y: 2 }`. */
  constructed(x, { n, f, s }) {
    if (s.length === 0) {
      this.text(n);
      return;
    }
    this.text(f === null ? `${n}(` : `${n} { `);
    for (let i = 0; i < s.length; i++) {
      const part = x[fieldName(i)];
      const kind = s.charCodeAt(i);
      if (i > 0) this.text(", ");
      if (f !== null) this.text(`${f[i]}: `);
      if (kind === FLOAT) this.text($textFloat(part));
      else if (kind === SINGLE) this.text($textF32(part));
      else if (kind === BOOL) this.text(part ? "True" : "False");
      else this.value(part);
    }
    this.text(f === null ? ")" : " }");
  }

  /** The debug text of `x`. */
  print(x) {
    this.step(x);
    const { pending } = this;
    // What is still to write, the next kind last and its operand before it.
    const stack = [];
    let out = "";
    // The texts and lists of items that groups set aside, innermost last.
    const outer = [];
    let items = null;
    for (;;) {
      while (pending.length > 0) stack.push(pending.pop());
      if (stack.length === 0) return out;
      const kind = stack.pop();
      const operand = stack.pop();
      if (kind === TEXT) {
        out += operand;
      } else if (kind === PART) {
        if (typeof operand === "object") this.step(operand);
        else out += scalar(operand);
      } else if (kind === OPEN_GROUP) {
        outer.push(items);
        items = [];
      } else if (kind === OPEN_ITEM) {
        outer.push(out);
        out = "";
      } else if (kind === CLOSE_ITEM) {
        items.push(out);
        out = outer.pop();
      } else {
        out += items.sort($compareText).join(", ");
        items = outer.pop();
      }
    }
  }
}

/** The debug text of a value that is no object. */
const scalar = (x) => {
  switch (typeof x) {
    case "string":
      return $debugString(x);
    case "boolean":
      return x ? "True" : "False";
    case "undefined":
      return "Nil";
    case "function":
      return "<fn>";
    default:
      return String(x);
  }
};

/** The debug text of `x` (§3.13, D-531). */
export const $debug = (x) => (typeof x === "object" ? new Printer().print(x) : scalar(x));

/**
 * Marks `w`, a function value just made, as the wrapper of the function
 * value `inner` at the refined function type whose text is `tag` (D-2525,
 * D-2822), and returns it.
 */
export const $fnWrap = (w, inner, tag) => {
  w.$wrapInner = inner;
  w.$wrapTag = tag;
  return w;
};

/**
 * Whether the function value `f` is a wrapper made for the function type
 * whose text is `tag`, or a wrapper around one, however deep (D-2822).
 */
export const $fnWrapped = (f, tag) => {
  for (let g = f; g.$wrapInner !== undefined; g = g.$wrapInner) {
    if (g.$wrapTag === tag) return true;
  }
  return false;
};
