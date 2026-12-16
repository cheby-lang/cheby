// The kernels of `std::heap` (D-1612, D-1613): a binary heap in a list.
// `before(x, y)` holds when `by(x, y)` is `Less`, or `Greater` when `max` is
// true. Each kernel calls `by` with the same arguments in the same order as
// native's.
//
// A sift compares the element that moves only with elements that have not
// moved. So a kernel reads the list that it was given until it knows every
// move, and then changes the list in one step. `by` can fail, suspend or look
// at the same list, and finds it as it was.
//
// A kernel whose name ends in `$s` is for a `by` that may suspend.

import { $call2, $callS, $dup } from "../runtime-js/rt.mjs";
import {
  $EmptyList, $listAt, $listOfBorrowed, $listToArray, $listUpdate,
} from "../runtime-js/list.mjs";

const LESS = 0;
const GREATER = 2;
/** The tag of the `Order` with which an element goes first. */
const firstTag = (max) => (max ? GREATER : LESS);

/** `$listUpdate` of the borrowed `items`, in place when its count is 1. */
const update = (items, places, values, length, gone) => {
  if (items.h !== 1) return $listUpdate($dup(items), places, values, length, gone);
  return $dup($listUpdate(items, places, values, length, gone));
};

export const sys_push = (items, item, max, by) => {
  const first = firstTag(max);
  const places = [];
  const values = [];
  let i = items.n;
  while (i > 0) {
    const above = (i - 1) >>> 1;
    const parent = $listAt(items, above);
    if ($call2(by, $dup(item), $dup(parent)).t !== first) break;
    places.push(i);
    values.push(parent);
    i = above;
  }
  places.push(i);
  values.push($dup(item));
  return update(items, places, values, items.n + 1, undefined);
};

export function* sys_push$s(items, item, max, by) {
  const first = firstTag(max);
  const places = [];
  const values = [];
  let i = items.n;
  while (i > 0) {
    const above = (i - 1) >>> 1;
    const parent = $listAt(items, above);
    if ((yield* $callS(by, $dup(item), $dup(parent))).t !== first) break;
    places.push(i);
    values.push(parent);
    i = above;
  }
  places.push(i);
  values.push($dup(item));
  return update(items, places, values, items.n + 1, undefined);
}

export const sys_pop = (items, max, by) => {
  const n = items.n - 1;
  if (n <= 0) return $EmptyList;
  const first = firstTag(max);
  const places = [];
  const values = [];
  const item = $listAt(items, n);
  let i = 0;
  for (let child = 1; child < n; child = 2 * i + 1) {
    let next = $listAt(items, child);
    if (child + 1 < n) {
      const right = $listAt(items, child + 1);
      if ($call2(by, $dup(right), $dup(next)).t === first) {
        next = right;
        child++;
      }
    }
    if ($call2(by, $dup(next), $dup(item)).t !== first) break;
    places.push(i);
    values.push(next);
    i = child;
  }
  places.push(i);
  values.push(item);
  return update(items, places, values, n, $listAt(items, 0));
};

export function* sys_pop$s(items, max, by) {
  const n = items.n - 1;
  if (n <= 0) return $EmptyList;
  const first = firstTag(max);
  const places = [];
  const values = [];
  const item = $listAt(items, n);
  let i = 0;
  for (let child = 1; child < n; child = 2 * i + 1) {
    let next = $listAt(items, child);
    if (child + 1 < n) {
      const right = $listAt(items, child + 1);
      if ((yield* $callS(by, $dup(right), $dup(next))).t === first) {
        next = right;
        child++;
      }
    }
    if ((yield* $callS(by, $dup(next), $dup(item))).t !== first) break;
    places.push(i);
    values.push(next);
    i = child;
  }
  places.push(i);
  values.push(item);
  return update(items, places, values, n, $listAt(items, 0));
}

/** Sifts element `i` of the first `n` elements of the array `a` down. */
const siftDown = (a, i, n, first, by) => {
  const item = a[i];
  for (let child = 2 * i + 1; child < n; child = 2 * i + 1) {
    if (child + 1 < n && $call2(by, $dup(a[child + 1]), $dup(a[child])).t === first) child++;
    if ($call2(by, $dup(a[child]), $dup(item)).t !== first) break;
    a[i] = a[child];
    i = child;
  }
  a[i] = item;
};

function* siftDown$s(a, i, n, first, by) {
  const item = a[i];
  for (let child = 2 * i + 1; child < n; child = 2 * i + 1) {
    if (
      child + 1 < n && (yield* $callS(by, $dup(a[child + 1]), $dup(a[child]))).t === first
    ) child++;
    if ((yield* $callS(by, $dup(a[child]), $dup(item))).t !== first) break;
    a[i] = a[child];
    i = child;
  }
  a[i] = item;
}

export const sys_from_list = (items, max, by) => {
  const a = $listToArray(items);
  const first = firstTag(max);
  for (let i = (a.length >>> 1) - 1; i >= 0; i--) siftDown(a, i, a.length, first, by);
  return $listOfBorrowed(a);
};

export function* sys_from_list$s(items, max, by) {
  const a = $listToArray(items);
  const first = firstTag(max);
  for (let i = (a.length >>> 1) - 1; i >= 0; i--) yield* siftDown$s(a, i, a.length, first, by);
  return $listOfBorrowed(a);
}

export const sys_to_list = (items, max, by) => {
  const a = $listToArray(items);
  const first = firstTag(max);
  const out = [];
  for (let n = a.length - 1; n >= 0; n--) {
    out.push(a[0]);
    a[0] = a[n];
    siftDown(a, 0, n, first, by);
  }
  return $listOfBorrowed(out);
};

export function* sys_to_list$s(items, max, by) {
  const a = $listToArray(items);
  const first = firstTag(max);
  const out = [];
  for (let n = a.length - 1; n >= 0; n--) {
    out.push(a[0]);
    a[0] = a[n];
    yield* siftDown$s(a, 0, n, first, by);
  }
  return $listOfBorrowed(out);
}
