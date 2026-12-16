// `Map` and `Set` (§3.8): a hash trie with 32-way nodes. The hash of a key
// gives its path, five bits a level, and equal hashes end in a *bucket*.
//
// An entry never changes and keeps its key's hash. A node is written in place
// by the one collection that made it, its *owner*, and never after another
// collection shares it. As for lists (list.mjs), an update of an owner makes
// the new collection the owner and the old one a *past* collection, which
// knows what to undo and does it only if the program looks at it. So a map
// that is built or updated step by step copies no node twice, every older
// version stays what it was, and an operation costs O(log n) amortized
// however the versions are used.
//
// The order of the entries is that of their hashes, which depend on the key of
// the process (D-093).
//
// A collection with an own property `h` holds handles (js-backend.md §6). It
// owns one count of each counted key and value, is changed in place while its
// count is 1, and takes a count of every entry when it is copied.

import {
  $call1, $callS, $drop, $dup, $flagged, $None, $room, $some, $T2,
} from "./rt.mjs";
import { $hashing, $hashInt, $hashString } from "./hash.mjs";
import { $equal, $hashUnder } from "./generic.mjs";
import { $listArray, $listOfBorrowed, $listOwning } from "./list.mjs";

class Entry {
  constructor(x, k, v) {
    /** The hash of the key. */
    this.x = x;
    this.k = k;
    /** The value; undefined in a set. */
    this.v = v;
  }
}

class Node {
  constructor(m, a, e) {
    /** A bit for each of the 32 places that is taken; 0 in a bucket. */
    this.m = m;
    /** The entries and nodes at those places, in order. */
    this.a = a;
    /** The owner that made the node and may change it. */
    this.e = e;
  }
}

const EMPTY = new Node(0, [], null);

/** What an owner's nodes know it by. */
class Owner {
  constructor() {
    /** The updates in place since the owner began. */
    this.c = 0;
  }
}

/** `t` of a past collection: the one made from it, and the entry that changed. */
class Past {
  constructor(next) {
    this.next = next;
    /** The entry before and after the change, or null where there is none. */
    this.was = null;
    this.now = null;
  }
}

/** What maps and sets share. */
class Trie {
  constructor(n, r, s, t) {
    /** The number of entries. */
    this.n = n;
    /** The root, or null for a past collection. */
    this.r = r;
    /** The key of its hashes. */
    this.s = s;
    /** An `Owner`, a `Past`, or null for a collection whose nodes are shared. */
    this.t = t;
  }

  $equal(other, equal, depth) {
    if (this.n !== other.n) return 1;
    settle(other);
    const isMap = this instanceof $Map;
    for (const { x, k, v } of entriesOf(this)) {
      const hash = this.s === other.s ? x : $hashUnder(k, other.s);
      const found = candidate(other.r, hash, k);
      if (found === null) return 1;
      let r = equal(k, found.k, depth);
      if (r === 0 && isMap) r = equal(v, found.v, depth);
      if (r !== 0) return r;
    }
    return 0;
  }

  $hash(h) {
    h.word(this.n);
    h.group((f) => eachEntry(this, f), this instanceof $Map);
  }

  $debug(p) {
    const isMap = this instanceof $Map;
    p.text(isMap ? "map::from_list([" : "set::from_list([");
    p.sorted((f) => eachEntry(this, f), isMap);
    p.text("])");
  }

  $parts(f) {
    eachEntry(this, (k, v) => {
      f(k);
      f(v);
    });
  }
}

export class $Map extends Trie {
  /** An empty collection of this kind that is not finished. */
  $fresh(s, t) {
    return new $Map(0, EMPTY, s, t);
  }
}

export class $Set extends Trie {
  $fresh(s, t) {
    return new $Set(0, EMPTY, s, t);
  }
}

export const $EmptyMap = new $Map(0, EMPTY, $hashing.key, null);
export const $EmptySet = new $Set(0, EMPTY, $hashing.key, null);

// Walks

const addEntries = (out, node) => {
  const { a } = node;
  for (let i = 0; i < a.length; i++) {
    const c = a[i];
    if (c instanceof Entry) out.push(c);
    else addEntries(out, c);
  }
};

/** The entries of `m` in its order, in a new array. */
const entriesOf = (m) => {
  settle(m);
  const out = [];
  addEntries(out, m.r);
  return out;
};

/** Calls `f` with the key and the value of each entry. */
const eachEntry = (m, f) => {
  for (const { k, v } of entriesOf(m)) f(k, v);
};

// Lookup

const hashOf = (k, s) =>
  typeof k === "string"
    ? $hashString(k, s)
    : typeof k === "number"
      ? $hashInt(k, s)
      : $hashUnder(k, s);

/** Whether two keys are equal. A key was hashed, so it holds no function. */
const same = (a, b) => a === b || (typeof a === "object" && $equal(a, b, undefined));

/** The number of bits of `v`. */
const count = (v) => {
  v -= (v >>> 1) & 0x55555555;
  v = (v & 0x33333333) + ((v >>> 2) & 0x33333333);
  return Math.imul((v + (v >>> 4)) & 0x0f0f0f0f, 0x01010101) >>> 24;
};

/**
 * The only entry that a key with the hash `x` can be equal to, or null. In a
 * bucket it is the one whose key is equal to `k`.
 */
const candidate = (node, x, k) => {
  for (let s = 0; ; s += 5) {
    const { m, a } = node;
    if (m === 0) {
      for (let i = 0; i < a.length && a[i].x === x; i++) if (same(a[i].k, k)) return a[i];
      return null;
    }
    const bit = 1 << ((x >>> s) & 31);
    if ((m & bit) === 0) return null;
    const c = a[count(m & (bit - 1))];
    if (c instanceof Entry) return c.x === x ? c : null;
    node = c;
  }
};

/** The entry under the key `k`, whose hash is `x`, or null. */
const find = (node, x, k) => {
  const e = candidate(node, x, k);
  return e !== null && same(e.k, k) ? e : null;
};

// Changes of a trie. Keys are compared before, by `find`: comparing may run
// Cheby code. From the walk on nothing calls back, and everything is made
// before the first write to a node that a collection shows, so a full stack
// leaves every collection as it was (D-2277).

/** The nodes of the last walk, from the root, and the place taken in each. */
const path = new Array(8).fill(EMPTY);
const places = new Array(8).fill(0);

// What to do with the array of a node.
const INSERT = 0;
const REPLACE = 1;
const REMOVE = 2;

/** Changes the array `a`. It calls nothing, so it does all or nothing. */
const change = (a, action, at, item) => {
  if (action === REPLACE) {
    a[at] = item;
  } else if (action === INSERT) {
    a.push(item);
    for (let i = a.length - 1; i > at; i--) a[i] = a[i - 1];
    a[at] = item;
  } else {
    for (let i = at + 1; i < a.length; i++) a[i - 1] = a[i];
    a.pop();
  }
};

/**
 * Makes a change in the node at `depth` of `path` and gives it the places
 * `m`. Nodes of `owner` are written, and others are copied up to the first
 * node of `owner` or the root. It returns the root.
 */
const apply = (depth, action, at, item, m, owner) => {
  for (;;) {
    const node = path[depth];
    if (node.e === owner) {
      change(node.a, action, at, item);
      node.m = m;
      return path[0];
    }
    const copy = new Node(m, node.a.slice(), owner);
    change(copy.a, action, at, item);
    if (depth === 0) return copy;
    depth--;
    at = places[depth];
    item = copy;
    action = REPLACE;
    m = path[depth].m;
  }
};

/**
 * A node at the shift `s` that holds `c`, an entry or a bucket of the hash
 * `x`, and the entry `e`.
 */
const branch = (s, c, x, e, owner) => {
  if (x === e.x) return new Node(0, [c, e], owner);
  const i = (x >>> s) & 31;
  const j = (e.x >>> s) & 31;
  if (i === j) return new Node(1 << i, [branch(s + 5, c, x, e, owner)], owner);
  return new Node((1 << i) | (1 << j), i < j ? [c, e] : [e, c], owner);
};

/**
 * Puts the entry `e` in the place of the entry `hit`, or adds it where
 * `hit` is null, and returns the root.
 */
const put = (root, e, hit, owner) => {
  const { x } = e;
  let node = root;
  let depth = 0;
  for (let s = 0; ; s += 5) {
    path[depth] = node;
    const { m, a } = node;
    if (m === 0 && a.length > 0) {
      if (a[0].x !== x) {
        const both = branch(s, node, a[0].x, e, owner);
        return apply(depth - 1, REPLACE, places[depth - 1], both, path[depth - 1].m, owner);
      }
      if (hit === null) return apply(depth, INSERT, a.length, e, 0, owner);
      return apply(depth, REPLACE, a.indexOf(hit), e, 0, owner);
    }
    const bit = 1 << ((x >>> s) & 31);
    const at = count(m & (bit - 1));
    if ((m & bit) === 0) return apply(depth, INSERT, at, e, m | bit, owner);
    const c = a[at];
    if (c instanceof Entry) {
      return apply(depth, REPLACE, at, c === hit ? e : branch(s + 5, c, c.x, e, owner), m, owner);
    }
    places[depth] = at;
    node = c;
    depth++;
  }
};

/** Takes the entry `hit` out and returns the root. */
const take = (root, hit, owner) => {
  const { x } = hit;
  let node = root;
  let depth = 0;
  for (let s = 0; ; s += 5) {
    path[depth] = node;
    const { m, a } = node;
    const bit = m === 0 ? 0 : 1 << ((x >>> s) & 31);
    const at = m === 0 ? a.indexOf(hit) : count(m & (bit - 1));
    if (a[at] !== hit) {
      places[depth] = at;
      node = a[at];
      depth++;
      continue;
    }
    if (depth === 0 || a.length !== 2 || !(a[1 - at] instanceof Entry)) {
      return apply(depth, REMOVE, at, null, m & ~bit, owner);
    }
    // An entry alone moves up to the first node that holds something else,
    // so that equal collections have the same nodes.
    const alone = a[1 - at];
    do depth--;
    while (depth > 0 && path[depth].a.length === 1);
    return apply(depth, REPLACE, places[depth], alone, path[depth].m, owner);
  }
};

// Versions

/** Makes `m` a collection with a root. */
const settle = (m) => {
  if (m.r === null) revive(m);
};

/**
 * Builds the past collection `m`: the owner gives its nodes up, and every
 * version between undoes its change, which costs what the change cost.
 */
const revive = (m) => {
  const between = [];
  let next = m;
  while (next.r === null) {
    between.push(next);
    next = next.t.next;
  }
  next.t = null;
  for (let i = between.length - 1; i >= 0; i--) {
    const past = between[i];
    const { was, now } = past.t;
    const owner = new Owner();
    const root = was === null ? take(next.r, now, owner) : put(next.r, was, now, owner);
    past.t = null;
    past.r = root;
    next = past;
  }
};

/**
 * Changes `m`, which holds no handles: `was` is its entry that goes or null,
 * and `now` the one that comes or null.
 */
const update = (m, was, now) => {
  settle(m);
  let owner = m.t;
  if (owner !== null && ++owner.c > 64 + (m.n >> 3)) {
    // A past collection is at most this many changes away from one that
    // has its nodes.
    m.t = null;
    owner = null;
  }
  if (owner === null) {
    const y = m.$fresh(m.s, new Owner());
    y.r = now === null ? take(m.r, was, y.t) : put(m.r, now, was, y.t);
    y.n = m.n + (now === null ? -1 : was === null ? 1 : 0);
    return y;
  }
  const y = m.$fresh(m.s, owner);
  const past = new Past(y);
  past.was = was;
  past.now = now;
  y.n = m.n + (now === null ? -1 : was === null ? 1 : 0);
  y.r = now === null ? take(m.r, was, owner) : put(m.r, now, was, owner);
  m.r = null;
  m.t = past;
  return y;
};

/** `m`, or an empty collection under the running code's key when it is empty. */
const current = (m) =>
  m.n === 0 && m.s !== $hashing.key ? m.$fresh($hashing.key, null) : m;

// Collections that hold handles

/** `m`, which is consumed, as a collection that may be changed in place. */
const counted = (m) => {
  $room();
  if (m.h === 1) {
    if (m.t === null) m.t = new Owner();
    return m;
  }
  settle(m);
  m.t = null;
  const y = m.$fresh(m.s, new Owner());
  y.n = m.n;
  y.r = m.r;
  if (m.h !== undefined) $parts(m, $dup);
  y.h = 1;
  $drop(m);
  return y;
};

const $parts = (m, f) => m.$parts(f);

/** `update` for `m`, which is consumed, and `now`, whose counts it takes over. */
const countedUpdate = (m, was, now) => {
  const y = counted(m);
  y.r = now === null ? take(y.r, was, y.t) : put(y.r, now, was, y.t);
  y.n += now === null ? -1 : was === null ? 1 : 0;
  if (was !== null) {
    // The stored key stays (D-588), so a replacement releases the value only.
    if (now === null) $drop(was.k);
    $drop(was.v);
  }
  return y;
};

/** Whether a change of `m` needs counts. */
const counts = (m, now) =>
  m.h !== undefined || (now !== null && ($flagged(now.k) || $flagged(now.v)));

/**
 * Changes the borrowed `m`. The counts of `now` are taken over. With a count
 * of 1 the caller drops the last reference to `m` right after, so `m` changes
 * in place and the result has a count more (D-525).
 */
const changeOf = (m, was, now) => {
  if (!counts(m, now)) return update(m, was, now);
  if (m.h !== 1) return countedUpdate($dup(m), was, now);
  return $dup(countedUpdate(m, was, now));
};

/** `Some` of a value whose count it takes over. */
const some = (v) => {
  const o = $some(v);
  if ($flagged(v)) o.h = 1;
  return o;
};

const pair = (a, b) => {
  const p = new $T2(a, b);
  if ($flagged(a) || $flagged(b)) p.h = 1;
  return p;
};

// The kernels of `std::map` and `std::set`. They borrow their arguments.

/** The entry of `m` under `k`, or null. The key is hashed in any case (D-233). */
const lookup = (m, k) => {
  const x = hashOf(k, m.s);
  settle(m);
  return find(m.r, x, k);
};

export const $mapGet = (m, k) => {
  const e = lookup(m, k);
  return e === null ? $None : some($dup(e.v));
};

export const $mapHas = (m, k) => lookup(m, k) !== null;

/** The stored element that is equal to `k` (D-1447). */
export const $setGet = (m, k) => {
  const e = lookup(m, k);
  return e === null ? $None : some($dup(e.k));
};

/** `m` with the value `v` under `k`, which replaces the key only if it is new. */
export const $mapInsert = (m, k, v) => {
  m = current(m);
  const x = hashOf(k, m.s);
  settle(m);
  const hit = find(m.r, x, k);
  return changeOf(m, hit, new Entry(x, hit === null ? $dup(k) : hit.k, $dup(v)));
};

/** `m` with the element `k`, or `m` itself when it has one. */
export const $setInsert = (m, k) => {
  m = current(m);
  const x = hashOf(k, m.s);
  settle(m);
  if (find(m.r, x, k) !== null) return $dup(m);
  return changeOf(m, null, new Entry(x, $dup(k), undefined));
};

export const $mapRemove = (m, k) => {
  const e = lookup(m, k);
  return e === null ? $dup(m) : changeOf(m, e, null);
};

export const $mapPop = (m, k) => {
  const e = lookup(m, k);
  if (e === null) return pair($None, $dup(m));
  const found = some($dup(e.v));
  return pair(found, changeOf(m, e, null));
};

/**
 * Takes the value under `k` out of `m`, a map whose count is 1, so that the
 * update of an upsert has the only reference to it. The entry stays with
 * nothing in it until the new value is there.
 */
const lift = (m, hit) => {
  const y = counted(m);
  const empty = new Entry(hit.x, hit.k, undefined);
  y.r = put(y.r, empty, hit, y.t);
  return empty;
};

/** Removes what `lift` left when the update failed. */
const unlift = (m, empty) => {
  m.r = take(m.r, empty, m.t);
  m.n--;
  $drop(empty.k);
};

export const $mapUpsert = (m, k, update) => {
  m = current(m);
  if (m.n === 0) {
    // Nothing needs the key's hash before the update, and a key without one
    // panics after it, as on native.
    const v = $call1(update, $None);
    const x = hashOf(k, m.s);
    settle(m);
    return changeOf(m, null, new Entry(x, $dup(k), v));
  }
  const x = hashOf(k, m.s);
  settle(m);
  const hit = find(m.r, x, k);
  if (hit === null) {
    const v = $call1(update, $None);
    return changeOf(m, null, new Entry(x, $dup(k), v));
  }
  if (m.h === 1) {
    const old = some(hit.v);
    const empty = lift(m, hit);
    let v;
    try {
      v = $call1(update, old);
    } catch (e) {
      unlift(m, empty);
      throw e;
    }
    return changeOf(m, empty, new Entry(x, hit.k, v));
  }
  const v = $call1(update, some($dup(hit.v)));
  return changeOf(m, hit, new Entry(x, hit.k, v));
};

/** `$mapUpsert` with an update that may suspend. */
export function* $mapUpsert$s(m, k, update) {
  m = current(m);
  if (m.n === 0) {
    const v = yield* $callS(update, $None);
    const x = hashOf(k, m.s);
    settle(m);
    return changeOf(m, null, new Entry(x, $dup(k), v));
  }
  const x = hashOf(k, m.s);
  settle(m);
  const hit = find(m.r, x, k);
  if (hit === null) {
    const v = yield* $callS(update, $None);
    return changeOf(m, null, new Entry(x, $dup(k), v));
  }
  if (m.h === 1) {
    const old = some(hit.v);
    const empty = lift(m, hit);
    let v;
    let done = false;
    // A fiber that is cancelled while it waits ends here as well.
    try {
      v = yield* $callS(update, old);
      done = true;
    } finally {
      if (!done) unlift(m, empty);
    }
    return changeOf(m, empty, new Entry(x, hit.k, v));
  }
  const v = yield* $callS(update, some($dup(hit.v)));
  return changeOf(m, hit, new Entry(x, hit.k, v));
}

/**
 * A collection of `n` entries: `key` and `value` give those of entry `i`,
 * borrowed. The first of equal keys stays, with the last value (D-588).
 */
const build = (empty, n, key, value, isCounted) => {
  const s = $hashing.key;
  const y = empty.$fresh(s, new Owner());
  for (let i = 0; i < n; i++) {
    const k = key(i);
    const x = hashOf(k, s);
    const hit = find(y.r, x, k);
    if (hit === null) {
      y.r = put(y.r, new Entry(x, k, value(i)), null, y.t);
      y.n++;
    } else if (empty === $EmptyMap) {
      y.r = put(y.r, new Entry(x, hit.k, value(i)), hit, y.t);
    }
  }
  if (isCounted) {
    $parts(y, $dup);
    y.h = 1;
  }
  return y;
};

const nothing = () => undefined;

/**
 * A set that a kernel fills: `add` tells whether its argument was not in it
 * yet. It borrows its elements.
 */
class HashSet {
  constructor() {
    this.set = $EmptySet.$fresh($hashing.key, new Owner());
  }
  add(k) {
    const { set } = this;
    const x = hashOf(k, set.s);
    if (find(set.r, x, k) !== null) return false;
    set.r = put(set.r, new Entry(x, k, undefined), null, set.t);
    return true;
  }
}
export const $hashSet = () => new HashSet();

/** `map::from_list`: the map of a list of pairs. */
export const $mapFromList = (xs) => {
  const a = $listArray(xs);
  return build($EmptyMap, xs.n, (i) => a[i].f0, (i) => a[i].f1, xs.h !== undefined);
};

/** `set::from_list`. */
export const $setFromList = (xs) => {
  const a = $listArray(xs);
  return build($EmptySet, xs.n, (i) => a[i], nothing, xs.h !== undefined);
};

/** The map of a constant: an array of `[key, value]` arrays. */
export const $mapOf = (entries) =>
  build($EmptyMap, entries.length, (i) => entries[i][0], (i) => entries[i][1], false);

/** The set of a constant: an array of its elements. */
export const $setOf = (items) => build($EmptySet, items.length, (i) => items[i], nothing, false);

export const $mapKeys = (m) => $listOfBorrowed(entriesOf(m).map((e) => e.k));
export const $mapValues = (m) => $listOfBorrowed(entriesOf(m).map((e) => e.v));
export const $mapToList = (m) => {
  const isCounted = m.h !== undefined;
  const pairs = entriesOf(m).map(({ k, v }) =>
    isCounted ? pair($dup(k), $dup(v)) : new $T2(k, v),
  );
  return $listOwning(pairs);
};
