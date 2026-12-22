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

// A node is an array: a bit for each of the 32 places that is taken (0 in a
// bucket), the owner that made the node and may change it, and the entries
// and nodes at those places, in order. One array is one object less to read
// per level than an object with an array in it.
const ITEMS = 2;

const EMPTY = [0, null];

/** What an owner's nodes know it by. */
class Owner {
  constructor() {
    /** The updates in place since the owner began. */
    this.c = 0;
  }
}

/** What maps and sets share. */
class Trie {
  constructor(n, r, s, t) {
    /** The number of entries. */
    this.n = n;
    /** The root. */
    this.r = r;
    /** The key of its hashes. */
    this.s = s;
    /** An `Owner`, or null for a collection whose nodes are shared. */
    this.t = t;
    /**
     * Null or, for a past collection, the one made from it. Then `r` is the
     * entry before that change and `t` the one after it, or null where there
     * is none.
     */
    this.p = null;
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
  /** A collection of this kind. */
  $make(n, r, s, t) {
    return new $Map(n, r, s, t);
  }
}

export class $Set extends Trie {
  $make(n, r, s, t) {
    return new $Set(n, r, s, t);
  }
}

export const $EmptyMap = new $Map(0, EMPTY, $hashing.key, null);
export const $EmptySet = new $Set(0, EMPTY, $hashing.key, null);

// Walks

const addEntries = (out, node) => {
  for (let i = ITEMS; i < node.length; i++) {
    const c = node[i];
    if (Array.isArray(c)) addEntries(out, c);
    else out.push(c);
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

/** The entry of the bucket `node` under the key `k`, whose hash is `x`, or null. */
const inBucket = (node, x, k) => {
  for (let i = ITEMS; i < node.length && node[i].x === x; i++) {
    if (same(node[i].k, k)) return node[i];
  }
  return null;
};

/**
 * The only entry that a key with the hash `x` can be equal to, or null. In a
 * bucket it is the one whose key is equal to `k`.
 */
const candidate = (node, x, k) => {
  for (let s = 0; ; s += 5) {
    const m = node[0];
    if (m === 0) return inBucket(node, x, k);
    const bit = 1 << ((x >>> s) & 31);
    if ((m & bit) === 0) return null;
    const c = node[ITEMS + count(m & (bit - 1))];
    if (!Array.isArray(c)) return c.x === x ? c : null;
    node = c;
  }
};

/** The entry under the key `k`, whose hash is `x`, or null. */
const find = (node, x, k) => {
  const e = candidate(node, x, k);
  return e !== null && same(e.k, k) ? e : null;
};

// Changes of a trie. Keys are compared before: comparing may run Cheby code.
// From the walk on nothing calls back. A change makes new nodes and ends with
// one write to a node that a collection shows, or with none, so a full stack
// leaves every collection as it was (D-2277).

/** The nodes of the last walk, from the root, and the place taken in each. */
const path = new Array(8).fill(EMPTY);
const places = new Array(8).fill(0);
/** The depth where it ended. */
let walked = 0;
/** The number of walks, by which code knows that its walk is the last one. */
let walks = 0;

/**
 * Walks down the path of the hash `x` and returns what it ends at: an entry,
 * a bucket, or null at a free place.
 */
const walk = (root, x) => {
  walks++;
  let node = root;
  for (let depth = 0; ; depth++) {
    path[depth] = node;
    const m = node[0];
    if (m === 0 && node.length > ITEMS) {
      walked = depth;
      return node;
    }
    const bit = 1 << ((x >>> (5 * depth)) & 31);
    const at = ITEMS + count(m & (bit - 1));
    places[depth] = at;
    const c = (m & bit) === 0 ? null : node[at];
    if (!Array.isArray(c)) {
      walked = depth;
      return c;
    }
    node = c;
  }
};

/**
 * `find` by `walk`. Its walk is still the last one when the key is no object:
 * comparing objects may run Cheby code, which may use other maps.
 */
const locate = (root, x, k) => {
  const c = walk(root, x);
  if (c === null) return null;
  if (Array.isArray(c)) return inBucket(c, x, k);
  return c.x === x && same(c.k, k) ? c : null;
};

/**
 * Puts `item` at the place `at` of the node at `depth` of `path`, and returns
 * the root. The first node of `owner` on the way up is written, and those
 * below it are copied.
 */
const replace = (depth, at, item, owner) => {
  for (;;) {
    const node = path[depth];
    if (node[1] === owner) {
      node[at] = item;
      return path[0];
    }
    const copy = node.slice();
    copy[1] = owner;
    copy[at] = item;
    if (depth === 0) return copy;
    depth--;
    at = places[depth];
    item = copy;
  }
};

/** Puts the new node `node` in the place of the one at `depth` of `path`. */
const replaceNode = (depth, node, owner) =>
  depth === 0 ? node : replace(depth - 1, places[depth - 1], node, owner);

/** `node` with `item` added at `at` and the places `m`. Its array fits exactly. */
const grown = (node, at, item, m, owner) => {
  const n = node.length;
  const y = new Array(n + 1);
  y[0] = m;
  y[1] = owner;
  for (let i = ITEMS; i < at; i++) y[i] = node[i];
  y[at] = item;
  for (let i = at; i < n; i++) y[i + 1] = node[i];
  return y;
};

/** `node` without what is at `at`, with the places `m`. */
const shrunk = (node, at, m, owner) => {
  const n = node.length - 1;
  const y = new Array(n);
  y[0] = m;
  y[1] = owner;
  for (let i = ITEMS; i < at; i++) y[i] = node[i];
  for (let i = at; i < n; i++) y[i] = node[i + 1];
  return y;
};

/**
 * A node at the shift `s` that holds `c`, an entry or a bucket of the hash
 * `x`, and the entry `e`.
 */
const branch = (s, c, x, e, owner) => {
  if (x === e.x) return pairOf(0, owner, c, e);
  const i = (x >>> s) & 31;
  const j = (e.x >>> s) & 31;
  const m = (1 << i) | (1 << j);
  if (i !== j) return i < j ? pairOf(m, owner, c, e) : pairOf(m, owner, e, c);
  const y = new Array(3);
  y[0] = m;
  y[1] = owner;
  y[2] = branch(s + 5, c, x, e, owner);
  return y;
};

const pairOf = (m, owner, c, d) => {
  const y = new Array(4);
  y[0] = m;
  y[1] = owner;
  y[2] = c;
  y[3] = d;
  return y;
};

/**
 * Puts the entry `e` in the place of the entry `hit`, or adds it where
 * `hit` is null, and returns the root. `isWalked` says that the last walk
 * was the one to `e`.
 */
const put = (root, e, hit, owner, isWalked) => {
  const { x } = e;
  if (!isWalked) walk(root, x);
  const depth = walked;
  const node = path[depth];
  const m = node[0];
  if (m === 0 && node.length > ITEMS) {
    if (node[ITEMS].x !== x) {
      return replaceNode(depth, branch(5 * depth, node, node[ITEMS].x, e, owner), owner);
    }
    if (hit !== null) return replace(depth, node.indexOf(hit, ITEMS), e, owner);
    return replaceNode(depth, grown(node, node.length, e, 0, owner), owner);
  }
  const at = places[depth];
  const bit = 1 << ((x >>> (5 * depth)) & 31);
  if ((m & bit) === 0) return replaceNode(depth, grown(node, at, e, m | bit, owner), owner);
  if (hit !== null) return replace(depth, at, e, owner);
  const c = node[at];
  return replace(depth, at, branch(5 * depth + 5, c, c.x, e, owner), owner);
};

/** Takes the entry `hit` out and returns the root. `isWalked` is as for `put`. */
const take = (root, hit, owner, isWalked) => {
  const { x } = hit;
  if (!isWalked) walk(root, x);
  let depth = walked;
  const node = path[depth];
  const isBucket = node[0] === 0;
  const at = isBucket ? node.indexOf(hit, ITEMS) : places[depth];
  // The other one of two.
  const alone = node.length === ITEMS + 2 ? node[2 * ITEMS + 1 - at] : null;
  if (depth === 0 || alone === null || Array.isArray(alone)) {
    const m = isBucket ? 0 : node[0] & ~(1 << ((x >>> (5 * depth)) & 31));
    return replaceNode(depth, shrunk(node, at, m, owner), owner);
  }
  // An entry alone moves up to the first node that holds something else, so
  // that equal collections have the same nodes.
  do depth--;
  while (depth > 0 && path[depth].length === ITEMS + 1);
  return replace(depth, places[depth], alone, owner);
};

// Versions

/** Makes `m` a collection with a root. */
const settle = (m) => {
  if (m.p !== null) revive(m);
};

/**
 * Builds the past collection `m`: the owner gives its nodes up, and every
 * version between undoes its change, which costs what the change cost.
 */
const revive = (m) => {
  const between = [];
  let next = m;
  while (next.p !== null) {
    between.push(next);
    next = next.p;
  }
  next.t = null;
  for (let i = between.length - 1; i >= 0; i--) {
    const past = between[i];
    const { r: was, t: now } = past;
    const root = changed(next.r, now, was, new Owner(), false);
    past.r = root;
    past.t = null;
    past.p = null;
    next = past;
  }
};

/** The root with the entry `was` replaced by `now`; null stands for no entry. */
const changed = (root, was, now, owner, isWalked) =>
  now === null ? take(root, was, owner, isWalked) : put(root, now, was, owner, isWalked);

/** The change of the number of entries by such a change. */
const added = (was, now) => (now === null ? -1 : was === null ? 1 : 0);

/**
 * Changes `m`, which holds no handles: `was` is its entry that goes or null,
 * and `now` the one that comes or null.
 */
const update = (m, was, now, isWalked) => {
  if (!isWalked) settle(m);
  const owner = m.t;
  const n = m.n + added(was, now);
  if (owner === null || ++owner.c > 64 + (m.n >> 3)) {
    // Also when the owner made many versions: a past collection is at most
    // this many changes away from one that has its nodes.
    m.t = null;
    const next = new Owner();
    return m.$make(n, changed(m.r, was, now, next, isWalked), m.s, next);
  }
  const y = m.$make(n, EMPTY, m.s, owner);
  y.r = changed(m.r, was, now, owner, isWalked);
  m.r = was;
  m.t = now;
  m.p = y;
  return y;
};

/** `m`, or an empty collection under the running code's key when it is empty. */
const current = (m) =>
  m.n === 0 && m.s !== $hashing.key ? m.$make(0, EMPTY, $hashing.key, null) : m;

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
  const y = m.$make(m.n, m.r, m.s, new Owner());
  if (m.h !== undefined) $parts(m, $dup);
  y.h = 1;
  $drop(m);
  return y;
};

const $parts = (m, f) => m.$parts(f);

/** `update` for `m`, which is consumed, and `now`, whose counts it takes over. */
const countedUpdate = (m, was, now) => {
  const y = counted(m);
  y.r = changed(y.r, was, now, y.t, false);
  y.n += added(was, now);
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
 * in place and the result has a count more (D-525). `isWalked` says that the
 * last walk was the one to the change in `m`.
 */
const changeOf = (m, was, now, isWalked) => {
  if (!counts(m, now)) return update(m, was, now, isWalked);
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

/** Whether the walk of `locate` to the key `k` is still the last one. */
const isPlain = (k) => typeof k !== "object";

/** `m` with the value `v` under `k`, which replaces the key only if it is new. */
export const $mapInsert = (m, k, v) => {
  m = current(m);
  const x = hashOf(k, m.s);
  settle(m);
  const hit = locate(m.r, x, k);
  return changeOf(m, hit, new Entry(x, hit === null ? $dup(k) : hit.k, $dup(v)), isPlain(k));
};

/** `m` with the element `k`, or `m` itself when it has one. */
export const $setInsert = (m, k) => {
  m = current(m);
  const x = hashOf(k, m.s);
  settle(m);
  if (locate(m.r, x, k) !== null) return $dup(m);
  return changeOf(m, null, new Entry(x, $dup(k), undefined), isPlain(k));
};

export const $mapRemove = (m, k) => {
  const x = hashOf(k, m.s);
  settle(m);
  const hit = locate(m.r, x, k);
  return hit === null ? $dup(m) : changeOf(m, hit, null, isPlain(k));
};

export const $mapPop = (m, k) => {
  const e = lookup(m, k);
  if (e === null) return pair($None, $dup(m));
  const found = some($dup(e.v));
  return pair(found, changeOf(m, e, null, false));
};

/**
 * Takes the value under `k` out of `m`, a map whose count is 1, so that the
 * update of an upsert has the only reference to it. The entry stays with
 * nothing in it until the new value is there.
 */
const lift = (m, hit) => {
  const y = counted(m);
  const empty = new Entry(hit.x, hit.k, undefined);
  y.r = put(y.r, empty, hit, y.t, false);
  return empty;
};

/** Removes what `lift` left when the update failed. */
const unlift = (m, empty) => {
  m.r = take(m.r, empty, m.t, false);
  m.n--;
  $drop(empty.k);
};

/**
 * The end of an upsert of a key `k` that an empty `m` did not have. Native
 * hashes the key only here, after the update, so a key without a hash
 * panics after it as well.
 */
const first = (m, k, v) => {
  let x;
  try {
    x = hashOf(k, m.s);
  } catch (e) {
    $drop(v);
    throw e;
  }
  return changeOf(m, null, new Entry(x, $dup(k), v), false);
};

export const $mapUpsert = (m, k, update) => {
  m = current(m);
  if (m.n === 0) return first(m, k, $call1(update, $None));
  const x = hashOf(k, m.s);
  settle(m);
  const hit = locate(m.r, x, k);
  const mine = isPlain(k) ? walks : -1;
  if (hit === null) {
    const v = $call1(update, $None);
    return changeOf(m, null, new Entry(x, $dup(k), v), walks === mine);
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
    return changeOf(m, empty, new Entry(x, hit.k, v), false);
  }
  const v = $call1(update, some($dup(hit.v)));
  return changeOf(m, hit, new Entry(x, hit.k, v), walks === mine);
};

/** `$mapUpsert` with an update that may suspend. */
export function* $mapUpsert$s(m, k, update) {
  m = current(m);
  if (m.n === 0) return first(m, k, yield* $callS(update, $None));
  const x = hashOf(k, m.s);
  settle(m);
  const hit = locate(m.r, x, k);
  const mine = isPlain(k) ? walks : -1;
  if (hit === null) {
    const v = yield* $callS(update, $None);
    return changeOf(m, null, new Entry(x, $dup(k), v), walks === mine);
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
    return changeOf(m, empty, new Entry(x, hit.k, v), false);
  }
  const v = yield* $callS(update, some($dup(hit.v)));
  return changeOf(m, hit, new Entry(x, hit.k, v), walks === mine);
}

/**
 * A collection of `n` entries: `key` and `value` give those of entry `i`,
 * borrowed. The first of equal keys stays, with the last value (D-588).
 */
const build = (empty, n, key, value, isCounted) => {
  const s = $hashing.key;
  const y = empty.$make(0, EMPTY, s, new Owner());
  for (let i = 0; i < n; i++) {
    const k = key(i);
    const x = hashOf(k, s);
    const hit = locate(y.r, x, k);
    if (hit === null) {
      y.r = put(y.r, new Entry(x, k, value(i)), null, y.t, isPlain(k));
      y.n++;
    } else if (empty === $EmptyMap) {
      y.r = put(y.r, new Entry(x, hit.k, value(i)), hit, y.t, isPlain(k));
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
    this.set = $EmptySet.$make(0, EMPTY, $hashing.key, new Owner());
  }
  add(k) {
    const { set } = this;
    const x = hashOf(k, set.s);
    if (locate(set.r, x, k) !== null) return false;
    set.r = put(set.r, new Entry(x, k, undefined), null, set.t, isPlain(k));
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

/**
 * The map of the keys of `m`, each with the element of the list `xs` at its
 * place in `$mapToList`'s order (D-2901). The nodes keep their shape, so no key
 * is hashed. It borrows both.
 */
export const $mapWithValues = (m, xs) => {
  settle(m);
  if (m.n === 0) return $EmptyMap;
  const values = $listArray(xs);
  const owner = new Owner();
  let next = 0;
  const copied = (node) => {
    const y = node.slice();
    y[1] = owner;
    for (let i = ITEMS; i < y.length; i++) {
      const c = y[i];
      y[i] = Array.isArray(c) ? copied(c) : new Entry(c.x, c.k, values[next++]);
    }
    return y;
  };
  const y = m.$make(m.n, copied(m.r), m.s, owner);
  if (m.h !== undefined || xs.h !== undefined) {
    $parts(y, $dup);
    y.h = 1;
  }
  return y;
};
