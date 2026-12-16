// `List` (§3.8): a persistent sequence that costs what a JS array costs as
// long as a program only goes forward, and O(log n) per operation otherwise.
//
// A list is a view of an array: elements `o` to `o + k` of `a`. What a view
// shows never changes, so views share arrays:
//
// - `push` writes behind the view when the view ends where the array ends.
//   Older views never see the new element. `prepend` does the same into the
//   free slots that an array built by `prepend` has before its elements.
// - A slice, and the `rest` of `[x, ..rest]`, is another view.
// - When the place behind or before a view is taken, the elements are copied
//   if they are few. Otherwise the list becomes a *rope*: its first `k`
//   elements stay in `a`, and `t` holds the rest, a balanced tree of views
//   and a last view that grows.
//
// `set` writes into the array too, when only one list shows it: an *owner*.
// The new list takes the array over, and the old one becomes a *past* list,
// which knows the new one and what to put back. It is built again only if
// the program looks at it. The first sets on a list that is no owner go to a
// rope; once they have cost as much as a copy would, the rope is copied into
// an array of its own and has an owner. So an operation costs O(log n)
// amortized however the versions of a list are used, and O(1) when only the
// newest is.
//
// A list with an own property `h` holds handles (js-backend.md §6). It owns
// one count of each counted element and it alone holds its array, so it is
// changed in place while its count is 1 and copied otherwise.

import { $call2, $callS, $drop, $dup, $flagged, $room } from "./rt.mjs";

/** What is in a free slot before the elements of an array. */
const HOLE = Symbol("free slot");

/** The most elements that `set` copies. */
const COPY = 64;
/**
 * The most elements that `push` and `prepend` copy when their place is
 * taken. A stack meets that at every push after a pop.
 */
const SHORT = 16;
/** The size of the piece that `set` cuts out of a longer view. */
const PIECE = 32;
/** The size up to which the first view of a list grows by copying. */
const FRONT = 512;
/** The most elements that `append` pushes one by one. */
const BULK = 128;
/** The length up to which a past list is built as a copy. */
const REBUILD = 256;

// The kinds of `t`.
const OWNER = 1;
const ROPE = 2;
const PAST = 3;

/** `t` of a list that is the only one to show its array. */
class Owner {
  constructor(c) {
    this.z = OWNER;
    /** The updates in place since the array was made. */
    this.c = c;
  }
}

/** `t` of a rope: the elements after the first `k`. */
class Rope {
  constructor(m, b, p, c) {
    this.z = ROPE;
    /** The tree of the elements in the middle, or null. */
    this.m = m;
    /** The array of the last view and the place where the view starts. */
    this.b = b;
    this.p = p;
    /** The updates and slow reads since the elements were in one array. */
    this.c = c;
  }
}

/** `t` of a past list: the list that has its array, and how that differs. */
class Past {
  constructor(next, i, v) {
    this.z = PAST;
    this.next = next;
    /** The indexes to put back, one or an array of them; -1 for none. */
    this.i = i;
    this.v = v;
  }
}

export class $List {
  constructor(a, o, k, n, t) {
    this.a = a;
    this.o = o;
    /** How many elements are in `a`: all but for a rope and a past list. */
    this.k = k;
    /** The length. */
    this.n = n;
    /** Null for a plain view. */
    this.t = t;
  }

  /** Calls `f` on each element. */
  $parts(f) {
    flatten(this);
    const { a, o, n } = this;
    for (let i = 0; i < n; i++) f(a[o + i]);
  }

  $equal(other, equal, depth) {
    const { n } = this;
    if (n !== other.n) return 1;
    flatten(this);
    flatten(other);
    const { a, o } = this;
    const { a: b, o: p } = other;
    for (let i = 0; i < n; i++) {
      const x = a[o + i];
      const y = b[p + i];
      if (x === y && typeof x !== "object" && typeof x !== "function") continue;
      const r = equal(x, y, depth);
      if (r !== 0) return r;
    }
    return 0;
  }

  $hash(h) {
    h.word(this.n);
    this.$parts((x) => h.push(x));
  }

  $debug(p) {
    flatten(this);
    p.text("[");
    p.separated(this.n, (i) => this.a[this.o + i]);
    p.text("]");
  }
}

/** The array of a list without elements in `a`. It is never written. */
const NOTHING = [];

/** The empty list. Its view does not end where its array does. */
export const $EmptyList = new $List(NOTHING, 1, 0, 0, null);

// Trees of views, balanced by height as AVL trees are. A leaf has height 0,
// its array in `l` and the place where it starts in `r`.

class Tree {
  constructor(h, n, l, r) {
    this.h = h;
    this.n = n;
    this.l = l;
    this.r = r;
  }
}

const leaf = (a, o, n) => new Tree(0, n, a, o);
const node = (l, r) => new Tree((l.h > r.h ? l.h : r.h) + 1, l.n + r.n, l, r);

/** `node(l, r)` where the heights differ by 2 at most. */
const balanced = (l, r) => {
  if (l.h > r.h + 1) {
    if (l.l.h >= l.r.h) return node(l.l, node(l.r, r));
    return node(node(l.l, l.r.l), node(l.r.r, r));
  }
  if (r.h > l.h + 1) {
    if (r.r.h >= r.l.h) return node(node(l, r.l), r.r);
    return node(node(l, r.l.l), node(r.l.r, r.r));
  }
  return node(l, r);
};

/** One leaf of the elements of two. */
const merged = (l, r) => {
  const a = l.l.slice(l.r, l.r + l.n);
  for (let i = 0; i < r.n; i++) a.push(r.l[r.r + i]);
  return leaf(a, 0, a.length);
};

/** The elements of `l` and then of `r`, where either may be null. */
const join = (l, r) => {
  if (l === null) return r;
  if (r === null) return l;
  if (l.h > r.h + 1) return balanced(l.l, join(l.r, r));
  if (r.h > l.h + 1) return balanced(join(l, r.l), r.r);
  // Small leaves next to each other become one, so that the number of leaves
  // follows the length.
  if (r.h === 0) {
    if (l.h === 0) {
      if (l.n + r.n <= PIECE) return merged(l, r);
    } else if (l.r.h === 0 && l.r.n + r.n <= PIECE) return node(l.l, merged(l.r, r));
  } else if (l.h === 0 && r.l.h === 0 && l.n + r.l.n <= PIECE) return node(merged(l, r.l), r.r);
  return node(l, r);
};

const firstLeaf = (t) => {
  while (t.h > 0) t = t.l;
  return t;
};
const lastLeaf = (t) => {
  while (t.h > 0) t = t.r;
  return t;
};
/** `t` without its first leaf, or null. */
const withoutFirst = (t) => {
  if (t.h === 0) return null;
  return t.l.h === 0 ? t.r : balanced(withoutFirst(t.l), t.r);
};
/** `t` without its last leaf, or null. */
const withoutLast = (t) => {
  if (t.h === 0) return null;
  return t.r.h === 0 ? t.l : balanced(t.l, withoutLast(t.r));
};

/** The first `i` elements of `t`, or null for none. */
const firstOf = (t, i) => {
  if (i <= 0) return null;
  if (i >= t.n) return t;
  if (t.h === 0) return leaf(t.l, t.r, i);
  return i <= t.l.n ? firstOf(t.l, i) : join(t.l, firstOf(t.r, i - t.l.n));
};
/** The elements of `t` from `i` on, or null for none. */
const restOf = (t, i) => {
  if (i <= 0) return t;
  if (i >= t.n) return null;
  if (t.h === 0) return leaf(t.l, t.r + i, t.n - i);
  return i >= t.l.n ? restOf(t.r, i - t.l.n) : join(restOf(t.l, i), t.r);
};

/** The view `a`, `o`, `n` with element `i` replaced. It copies a piece. */
const setView = (a, o, n, i, item) => {
  if (n <= COPY) {
    const copy = a.slice(o, o + n);
    copy[i] = item;
    return leaf(copy, 0, n);
  }
  const start = i - (i % PIECE);
  const end = Math.min(start + PIECE, n);
  const piece = a.slice(o + start, o + end);
  piece[i - start] = item;
  const before = start === 0 ? null : leaf(a, o, start);
  const after = end === n ? null : leaf(a, o + end, n - end);
  return join(join(before, leaf(piece, 0, end - start)), after);
};

const setTree = (t, i, item) => {
  if (t.h === 0) return setView(t.l, t.r, t.n, i, item);
  if (i < t.l.n) return join(setTree(t.l, i, item), t.r);
  return join(t.l, setTree(t.r, i - t.l.n, item));
};

// The forms of a list

/** The list of the elements of `t`, with `c` in a rope. */
const ofTree = (t, c) => {
  if (t === null) return $EmptyList;
  const first = firstLeaf(t);
  if (t.h === 0) return new $List(first.l, first.r, first.n, first.n, null);
  const last = lastLeaf(t);
  const middle = withoutLast(withoutFirst(t));
  return new $List(first.l, first.r, first.n, t.n, new Rope(middle, last.l, last.r, c));
};

/** The length of the last view of the rope `x`. */
const lastLength = (x) => x.n - x.k - (x.t.m === null ? 0 : x.t.m.n);

/** All elements of `x`, a plain view or a rope, as a tree. */
const treeOf = (x) => {
  const first = leaf(x.a, x.o, x.k);
  const { t } = x;
  return t === null ? first : join(join(first, t.m), leaf(t.b, t.p, lastLength(x)));
};

/** Adds the elements of `t` to the array `out`. */
const addTree = (out, t) => {
  if (t.h === 0) {
    for (let i = t.r; i < t.r + t.n; i++) out.push(t.l[i]);
  } else {
    addTree(out, t.l);
    addTree(out, t.r);
  }
};

/** A new array of the elements of `x`, which is no past list. */
const copied = (x) => {
  const out = x.a.slice(x.o, x.o + x.k);
  if (x.k < x.n) {
    const { m, b, p } = x.t;
    if (m !== null) addTree(out, m);
    for (let i = p, end = p + lastLength(x); i < end; i++) out.push(b[i]);
  }
  return out;
};

/** Puts all elements of `x` into one array, so that `a` shows them all. */
const flatten = (x) => {
  if (x.k === x.n) return;
  if (x.t.z === PAST) {
    revive(x);
    if (x.k === x.n) return;
  }
  const a = copied(x);
  const t = new Owner(0);
  x.a = a;
  x.o = 0;
  x.k = x.n;
  x.t = t;
};

/**
 * Makes `x` a list whose array others may show: no past list, and no owner,
 * whose array the next `set` changes.
 */
const share = (x) => {
  if (x.t !== null) {
    if (x.t.z === PAST) revive(x);
    if (x.t !== null && x.t.z === OWNER) x.t = null;
  }
};

/** `a`, the elements of the list after the past one `t`, put back to `n`. */
const putBack = (a, t, n) => {
  const { i, v } = t;
  if (a.length > n) a.length = n;
  if (typeof i !== "number") {
    for (let j = 0; j < i.length; j++) {
      if (i[j] === a.length) a.push(v[j]);
      else a[i[j]] = v[j];
    }
  } else if (i >= 0) a[i] = v;
};

/**
 * Builds the past list `x`. A short one is a copy. For a longer one the
 * owner gives its array up, and every list between gets a rope that shares
 * it: one `set` for each update that was made in place, which paid for it.
 */
const revive = (x) => {
  const between = [];
  let next = x;
  while (next.t !== null && next.t.z === PAST) {
    between.push(next);
    next = next.t.next;
  }
  if (x.n <= REBUILD) {
    const a = copied(next);
    for (let i = between.length - 1; i >= 0; i--) putBack(a, between[i].t, between[i].n);
    const t = new Owner(0);
    x.a = a;
    x.o = 0;
    x.k = x.n;
    x.t = t;
    return;
  }
  share(next);
  for (let i = between.length - 1; i >= 0; i--) {
    const y = between[i];
    const { i: at, v } = y.t;
    let z = next.n > y.n ? slice(next, 0, y.n) : next;
    if (typeof at !== "number") {
      for (let j = 0; j < at.length; j++) {
        z = at[j] === z.n ? $listPush(z, v[j]) : set(z, at[j], v[j]);
      }
    } else if (at >= 0) z = set(z, at, v);
    share(z);
    y.a = z.a;
    y.o = z.o;
    y.k = z.k;
    y.t = z.t;
    next = y;
  }
};

/** Turns `x`, whose array `y` takes over, into a past list. */
const supersede = (x, t) => {
  x.a = NOTHING;
  x.k = 0;
  x.t = t;
};

/** How many updates in place an array takes before the next is in a copy. */
const patience = (n) => Math.max(n >> 2, 64);

// Making and reading lists

/**
 * The list of the elements of `a`, which nobody else changes afterwards and
 * whose counts the list takes over.
 */
export const $listOf = (a) => {
  const n = a.length;
  if (n === 0) return $EmptyList;
  const x = new $List(a, 0, n, n, null);
  for (let i = 0; i < n; i++) {
    if ($flagged(a[i])) {
      x.h = 1;
      break;
    }
  }
  return x;
};

/** `$listOf` for an array that a kernel just made and nobody else holds. */
export const $listOwning = (a) => {
  const x = $listOf(a);
  if (x.n > COPY && x.h === undefined) x.t = new Owner(0);
  return x;
};

/** The elements of `x` in a new array. It counts nothing. */
export const $listToArray = (x) => {
  if (x.k !== x.n && x.t.z === PAST) revive(x);
  return copied(x);
};

/**
 * The elements of `x` in an array that the caller only reads, and only until
 * it calls Cheby code: the array may be that of `x`, which can grow.
 */
export const $listArray = (x) => {
  flatten(x);
  return x.o === 0 && x.a.length === x.n ? x.a : x.a.slice(x.o, x.o + x.n);
};

export const $listLength = (x) => x.n;

/** Element `i` of `x`, which is in it, borrowed. */
export const $listAt = (x, i) => (i < x.k ? x.a[x.o + i] : farther(x, i));

/** Element `i` of `x`, which is in it, with a count of its own. */
export const $listGet = (x, i) => {
  const item = i < x.k ? x.a[x.o + i] : farther(x, i);
  return x.h === undefined ? item : $dup(item);
};

/** An element that is not in `a`. */
const farther = (x, i) => {
  if (x.t.z === PAST) {
    revive(x);
    return $listAt(x, i);
  }
  const { t } = x;
  let j = i - x.k;
  let { m } = t;
  if (m !== null) {
    if (j < m.n) {
      // Many reads pay for a copy, which makes the others fast.
      t.c++;
      if (t.c > x.n >> 3) {
        t.c = 0;
        flatten(x);
        return x.a[i];
      }
      while (m.h > 0) {
        if (j < m.l.n) m = m.l;
        else {
          j -= m.l.n;
          m = m.r;
        }
      }
      return m.l[m.r + j];
    }
    j -= m.n;
  }
  return t.b[t.p + j];
};

// Adding and updating. These consume their arguments.

/** `x` with `item` at the end. */
export const $listPush = (x, item) => {
  const { a, o, n } = x;
  if (
    o + n === a.length && x.t === null && o <= n + COPY && x.h === undefined && !$flagged(item)
  ) {
    const y = new $List(a, o, n + 1, n + 1, null);
    a.push(item);
    return y;
  }
  return pushFar(x, item);
};

const pushFar = (x, item) => {
  if (x.h !== undefined || $flagged(item)) return countedPush(x, item);
  const { n } = x;
  if (n === 0) return new $List([item], 0, 1, 1, null);
  if (x.k !== n && x.t.z === PAST) revive(x);
  const { a, o, k, t } = x;
  if (k === n) {
    if (t !== null) {
      if (++t.c <= patience(n)) {
        const y = new $List(a, o, n + 1, n + 1, t);
        const past = new Past(y, -1, undefined);
        a.push(item);
        supersede(x, past);
        return y;
      }
      x.t = null;
      return $listPush(x, item);
    }
    if (n <= SHORT) {
      const copy = a.slice(o, o + n);
      copy.push(item);
      return new $List(copy, 0, n + 1, n + 1, null);
    }
    // The place is taken, or most of the array is in front of the view, as
    // in a queue: the old elements can go once the new view is the first.
    return new $List(a, o, n, n + 1, new Rope(null, [item], 0, 0));
  }
  const { m, b, p } = t;
  const length = lastLength(x);
  if (p + length === b.length) {
    const y = new $List(a, o, k, n + 1, t);
    b.push(item);
    return y;
  }
  const c = spend(t);
  if (length <= SHORT) {
    const copy = b.slice(p, p + length);
    copy.push(item);
    return new $List(a, o, k, n + 1, new Rope(m, copy, 0, c));
  }
  return new $List(a, o, k, n + 1, new Rope(join(m, leaf(b, p, length)), [item], 0, c));
};

/** Takes what the rope `t` has saved for a copy; only one list may use it. */
const spend = (t) => {
  const { c } = t;
  t.c = 0;
  return c;
};

/** An array with `free` free slots and then the view `a`, `o`, `n`. */
const withRoom = (free, a, o, n) => {
  const b = [];
  for (let i = 0; i < free; i++) b.push(HOLE);
  for (let i = o; i < o + n; i++) b.push(a[i]);
  return b;
};

/** `x` with `item` at the front. */
export const $listPrepend = (x, item) => {
  const { a, k } = x;
  const o = x.o - 1;
  // An owner's array has no free slots, so this writes into no owner's.
  if (o >= 0 && k > 0 && a[o] === HOLE && x.h === undefined && !$flagged(item)) {
    const y = new $List(a, o, k + 1, x.n + 1, x.t);
    a[o] = item;
    return y;
  }
  return prependFar(x, item);
};

const prependFar = (x, item) => {
  if (x.h !== undefined || $flagged(item)) return countedPrepend(x, item);
  share(x);
  const { a, o, k, n, t } = x;
  if (k <= SHORT || (o === 0 && k <= FRONT)) {
    const free = Math.max(k, 7);
    const b = withRoom(free, a, o, k);
    b[free - 1] = item;
    return new $List(b, free - 1, k + 1, n + 1, t);
  }
  const b = withRoom(7, NOTHING, 0, 0);
  b.push(item);
  if (t === null) return new $List(b, 7, 1, n + 1, new Rope(null, a, o, 0));
  const { m, b: last, p } = t;
  return new $List(b, 7, 1, n + 1, new Rope(join(leaf(a, o, k), m), last, p, spend(t)));
};

/** `x` with element `i` replaced, or `x` when `i` is outside it (D-318). */
export const $listSet = (x, i, item) => {
  if (i < 0 || i >= x.n) {
    $drop(item);
    return x;
  }
  if (x.h !== undefined || $flagged(item)) return countedSet(x, i, item);
  return set(x, i, item);
};

/** `$listSet` on a list without counts. */
const set = (x, i, item) => {
  const { a, o, n, t } = x;
  if (t !== null && t.z === OWNER) {
    if (++t.c <= patience(n)) {
      const y = new $List(a, o, n, n, t);
      const past = new Past(y, i, a[o + i]);
      a[o + i] = item;
      supersede(x, past);
      return y;
    }
    // A past list is at most this many updates away from an array.
    const copy = a.slice(o, o + n);
    copy[i] = item;
    const y = new $List(copy, 0, n, n, new Owner(0));
    x.t = null;
    return y;
  }
  if (n <= COPY) {
    const copy = $listToArray(x);
    copy[i] = item;
    return new $List(copy, 0, n, n, null);
  }
  if (t === null) return ofTree(setView(a, o, n, i, item), 1);
  if (t.z === PAST) {
    revive(x);
    return set(x, i, item);
  }
  const c = spend(t) + 1;
  if (c > n >> 4) {
    flatten(x);
    return set(x, i, item);
  }
  const { k } = x;
  const { m, b, p } = t;
  if (i < k) {
    const first = setView(a, o, k, i, item);
    if (first.h === 0) return new $List(first.l, 0, k, n, new Rope(m, b, p, c));
    const { l, r, n: length } = firstLeaf(first);
    return new $List(l, r, length, n, new Rope(join(withoutFirst(first), m), b, p, c));
  }
  const j = i - k;
  const before = m === null ? 0 : m.n;
  if (j < before) return new $List(a, o, k, n, new Rope(setTree(m, j, item), b, p, c));
  const last = setView(b, p, n - k - before, j - before, item);
  if (last.h === 0) return new $List(a, o, k, n, new Rope(m, last.l, 0, c));
  const { l, r } = lastLeaf(last);
  return new $List(a, o, k, n, new Rope(join(m, withoutLast(last)), l, r, c));
};

/**
 * `x` with the elements at the indexes `is` replaced by `vs` and its length
 * `length`, which is at most one more or less: a new last element is among
 * `vs`. It is what a heap's update does, as one step. The elements only
 * move, except that `vs` may have a new one, whose count the list takes over,
 * and that the list gives up `gone`.
 */
export const $listUpdate = (x, is, vs, length, gone) => {
  if (x.h !== undefined || vs.some($flagged)) {
    const y = counted(x);
    for (let j = 0; j < is.length; j++) y.a[y.o + is[j]] = vs[j];
    y.a.length = y.o + length;
    y.k = length;
    y.n = length;
    $drop(gone);
    return y;
  }
  const { n } = x;
  if (x.k !== n && x.t.z === PAST) revive(x);
  if (x.k !== n && x.t.c > n >> 4) flatten(x);
  const { a, o, t } = x;
  if (n <= COPY || (t !== null && t.z === OWNER && t.c > patience(n))) {
    const copy = copied(x);
    putBack(copy, { i: is, v: vs }, length);
    if (t !== null && t.z === OWNER) x.t = null;
    return new $List(copy, 0, length, length, length > COPY ? new Owner(0) : null);
  }
  if (t !== null && t.z === OWNER) {
    t.c += is.length;
    const at = is.filter((i) => i < length);
    if (length < n) at.push(n - 1);
    const y = new $List(a, o, length, length, t);
    const old = at.filter((i) => i < n);
    const past = new Past(y, old, old.map((i) => a[o + i]));
    putBack(a, { i: is, v: vs }, length);
    supersede(x, past);
    return y;
  }
  let y = length < n ? slice(x, 0, length) : x;
  for (let j = 0; j < is.length; j++) {
    y = is[j] === y.n ? $listPush(y, vs[j]) : set(y, is[j], vs[j]);
  }
  return y;
};

/** The elements of `x`, which is consumed, and then those of `y`, which is not. */
export const $listAppend = (x, y) => {
  if (y.n === 0) return x;
  if (x.n === 0) return $dup(y);
  if (x.h !== undefined || y.h !== undefined) return countedAppend(x, y);
  const n = x.n + y.n;
  if (y.n <= BULK) {
    // This can put `y` into one array, and `y` may be `x`.
    const more = $listArray(y);
    share(x);
    const { a, o, k, t } = x;
    const b = t === null ? a : t.b;
    const p = t === null ? o : t.p;
    const length = t === null ? k : lastLength(x);
    const open = p + length === b.length && p <= length + COPY;
    if (open || length <= COPY) {
      const c = open ? b : b.slice(p, p + length);
      const q = open ? p : 0;
      const z =
        t === null
          ? new $List(c, q, n, n, null)
          : new $List(a, o, k, n, new Rope(t.m, c, q, spend(t)));
      // `more` may be `c` itself, which grows here.
      for (let i = 0, end = more.length; i < end; i++) c.push(more[i]);
      return z;
    }
  }
  share(x);
  share(y);
  let middle = null;
  let c = 0;
  if (x.t !== null) {
    middle = join(x.t.m, leaf(x.t.b, x.t.p, lastLength(x)));
    c += spend(x.t);
  }
  if (y.t === null) return new $List(x.a, x.o, x.k, n, new Rope(middle, y.a, y.o, c));
  const { m, b, p } = y.t;
  middle = join(join(middle, leaf(y.a, y.o, y.k)), m);
  return new $List(x.a, x.o, x.k, n, new Rope(middle, b, p, c + spend(y.t)));
};

// Slices

/** Elements `start` to `end`, of which there is one, of `x` without counts. */
const slice = (x, start, end) => {
  const n = end - start;
  if (n === x.n) return x;
  share(x);
  const { a, o, k, t } = x;
  if (end <= k) return view(a, o + start, n);
  const { m, b, p } = t;
  const before = k + (m === null ? 0 : m.n);
  if (start >= before) return view(b, p + start - before, n);
  if (start < k && end > before) return new $List(a, o + start, k - start, n, t);
  return ofTree(restOf(firstOf(treeOf(x), end), start), 0);
};

/** A plain view. A few elements are copied out of an array of many. */
const view = (a, o, n) =>
  n <= PIECE && a.length > 16 * PIECE
    ? new $List(a.slice(o, o + n), 0, n, n, null)
    : new $List(a, o, n, n, null);

/**
 * Elements `start` to `end` of `x`, cut to what there is (D-298). `x` is
 * borrowed.
 */
export const $listSlice = (x, start, end) => {
  if (start < 0) start = 0;
  if (end > x.n) end = x.n;
  if (start >= end) return $EmptyList;
  if (x.h === undefined) return slice(x, start, end);
  return end - start === x.n ? $dup(x) : countedView(x, start, end);
};

/** `$listSlice` of a list that is consumed. */
export const $listSliceOwned = (x, start, end) => {
  if (x.h === undefined) return $listSlice(x, start, end);
  if (start < 0) start = 0;
  if (end > x.n) end = x.n;
  return countedSlice(x, start, end);
};

/** The element that `$listUncons` read. */
let head;

/** The element that the `$listUncons` right before read, with its count. */
export const $listHead = () => head;

/**
 * Elements `start` to `end` of `x`, which is borrowed. Element `at` is kept
 * for `$listHead`.
 */
export const $listUncons = (x, at, start, end) => {
  if (x.h === undefined) return uncons(x, at, start, end);
  const item = $dup($listAt(x, at));
  const rest = $listSlice(x, start, end);
  head = item;
  return rest;
};

/** `$listUncons` of a list that is consumed. */
export const $listUnconsOwned = (x, at, start, end) => {
  if (x.h === undefined) return uncons(x, at, start, end);
  return countedUncons(x, at, start, end);
};

/** A pattern step: `[x, ..rest]` and `[..rest, x]` first. */
const uncons = (x, at, start, end) => {
  const { a, o, k, t } = x;
  const n = x.n - 1;
  if (k > 1 && n !== PIECE) {
    if (at === 0 && start === 1 && end === n + 1) {
      if (t === null) {
        const rest = new $List(a, o + 1, n, n, null);
        head = a[o];
        return rest;
      }
      if (t.z === ROPE) {
        const rest = new $List(a, o + 1, k - 1, n, t);
        head = a[o];
        return rest;
      }
    } else if (t === null && at === n && start === 0 && end === n) {
      const rest = new $List(a, o, n, n, null);
      head = a[o + n];
      return rest;
    }
  }
  return unconsFar(x, at, start, end);
};

const unconsFar = (x, at, start, end) => {
  if (x.k !== x.n && x.t.z === PAST) revive(x);
  const item = $listAt(x, at);
  let rest;
  if (x.k === 1 && x.n > 1 && start === 1 && end === x.n) rest = afterFirst(x);
  else if (x.k !== x.n && end === x.n - 1 && start === 0) rest = beforeLast(x);
  else rest = $listSlice(x, start, end);
  head = item;
  return rest;
};

/** A rope without its first view. */
const afterFirst = (x) => {
  const n = x.n - x.k;
  const { m, b, p } = x.t;
  if (m === null) return new $List(b, p, n, n, null);
  const { l, r, n: k } = firstLeaf(m);
  return new $List(l, r, k, n, new Rope(withoutFirst(m), b, p, spend(x.t)));
};

/** A rope without its last element. */
const beforeLast = (x) => {
  const { a, o, k, t } = x;
  const n = x.n - 1;
  if (lastLength(x) > 1) return new $List(a, o, k, n, t);
  if (t.m === null) return new $List(a, o, k, k, null);
  const { l, r } = lastLeaf(t.m);
  return new $List(a, o, k, n, new Rope(withoutLast(t.m), l, r, spend(t)));
};

// Lists that hold handles. Each is a plain view of an array of its own, which
// ends where the view does.

/** A new list of elements `start` to `end` of `x`, with counts of their own. */
const countedView = (x, start, end) => {
  flatten(x);
  const a = x.a.slice(x.o + start, x.o + end);
  if (x.h !== undefined) for (const item of a) $dup(item);
  const y = new $List(a, 0, a.length, a.length, null);
  y.h = 1;
  return y;
};

/** `x`, which is consumed, as a list that may be changed in place. */
const counted = (x) => {
  $room();
  if (x.h === 1) return x;
  const y = countedView(x, 0, x.n);
  $drop(x);
  return y;
};

const countedPush = (x, item) => {
  const y = counted(x);
  if (y.o > y.n + COPY) {
    y.a = y.a.slice(y.o);
    y.o = 0;
  }
  y.a.push(item);
  y.k++;
  y.n++;
  return y;
};

const countedPrepend = (x, item) => {
  const y = counted(x);
  if (y.o === 0) {
    const free = Math.max(y.n, 7);
    y.a = withRoom(free, y.a, 0, y.n);
    y.o = free;
  }
  y.o--;
  y.a[y.o] = item;
  y.k++;
  y.n++;
  return y;
};

const countedSet = (x, i, item) => {
  const y = counted(x);
  const old = y.a[y.o + i];
  y.a[y.o + i] = item;
  $drop(old);
  return y;
};

const countedAppend = (x, y) => {
  const more = $listToArray(y);
  if (y.h !== undefined) for (const item of more) $dup(item);
  const z = counted(x);
  for (const item of more) z.a.push(item);
  z.n += more.length;
  z.k = z.n;
  return z;
};

/** Cuts `x`, which is consumed, and releases what it alone held (D-893). */
const countedSlice = (x, start, end) => {
  $room();
  if (start >= end) {
    $drop(x);
    return $EmptyList;
  }
  if (x.h > 1) {
    const y = countedView(x, start, end);
    $drop(x);
    return y;
  }
  const { a, o } = x;
  const cut = a.slice(o, o + start).concat(a.slice(o + end));
  a.length = o + end;
  a.fill(HOLE, o, o + start);
  x.o = o + start;
  x.k = end - start;
  x.n = end - start;
  for (const item of cut) $drop(item);
  return x;
};

const countedUncons = (x, at, start, end) => {
  const item = $dup($listAt(x, at));
  const rest = countedSlice(x, start, Math.min(end, x.n));
  head = item;
  return rest;
};

// For the kernels of `std::list`, which borrow their arguments

/**
 * Calls `f`, which consumes its first argument, with the borrowed `x`. With
 * a count of 1 the caller drops the last reference right after, so `f` may
 * change `x` in place, and the result then has a count more (D-525).
 */
export const $lend = (x, f, p, q) => {
  if (x.h === 1) {
    const y = f(x, p, q);
    return y === x ? $dup(y) : y;
  }
  return f($dup(x), p, q);
};

/** The list of borrowed elements: it takes a count of each. */
export const $listOfBorrowed = (a) => {
  const x = $listOwning(a);
  if (x.h !== undefined) for (const item of a) $dup(item);
  return x;
};

/**
 * A stable merge sort from the bottom up (D-1448): runs of one element are
 * merged in adjacent pairs, front to back, and a last run without a partner
 * waits for the next round. The right element goes first only when `by`
 * returns `Greater`. Native calls `by` on the same pairs in the same order.
 * `from` is changed.
 */
export const $sortWith = (from, by) => {
  const n = from.length;
  let into = from.slice();
  for (let width = 1; width < n; width *= 2) {
    for (let start = 0; start < n; start += 2 * width) {
      const middle = Math.min(start + width, n);
      const end = Math.min(middle + width, n);
      let i = start;
      let j = middle;
      let at = start;
      while (i < middle && j < end) {
        const x = from[i];
        const y = from[j];
        if ($call2(by, $dup(x), $dup(y)).t === 2) {
          into[at++] = y;
          j++;
        } else {
          into[at++] = x;
          i++;
        }
      }
      while (i < middle) into[at++] = from[i++];
      while (j < end) into[at++] = from[j++];
    }
    [from, into] = [into, from];
  }
  return from;
};

/** `$sortWith` for a `by` that may suspend. */
export function* $sortWith$s(from, by) {
  const n = from.length;
  let into = from.slice();
  for (let width = 1; width < n; width *= 2) {
    for (let start = 0; start < n; start += 2 * width) {
      const middle = Math.min(start + width, n);
      const end = Math.min(middle + width, n);
      let i = start;
      let j = middle;
      let at = start;
      while (i < middle && j < end) {
        const x = from[i];
        const y = from[j];
        if ((yield* $callS(by, $dup(x), $dup(y))).t === 2) {
          into[at++] = y;
          j++;
        } else {
          into[at++] = x;
          i++;
        }
      }
      while (i < middle) into[at++] = from[i++];
      while (j < end) into[at++] = from[j++];
    }
    [from, into] = [into, from];
  }
  return from;
}
