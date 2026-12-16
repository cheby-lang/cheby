// The kernels of `std::list` (D-484). They borrow their arguments, as native's
// do, and runtime-js/list.mjs has the lists.

import { $dup, $flagged, $None, $some, $T2 } from "../runtime-js/rt.mjs";
import { $hashSet } from "../runtime-js/map.mjs";
import {
  $lend, $listAppend, $listArray, $listGet, $listLength, $listOfBorrowed, $listPrepend, $listPush,
  $listSet, $listSlice, $listSliceOwned, $listToArray, $sortWith, $sortWith$s,
} from "../runtime-js/list.mjs";

export const length = $listLength;

export const get = (xs, index) => {
  if (index < 0 || index >= xs.n) return $None;
  const item = $listGet(xs, index);
  const found = $some(item);
  if ($flagged(item)) found.h = 1;
  return found;
};

export const push = (xs, item) => $lend(xs, $listPush, $dup(item));

export const prepend = (xs, item) => $lend(xs, $listPrepend, $dup(item));

export const append = (xs, other) =>
  // With itself a list must not change while it is read.
  xs === other ? $listAppend($dup(xs), other) : $lend(xs, $listAppend, other);

export const set = (xs, index, item) =>
  index < 0 || index >= xs.n ? $dup(xs) : $lend(xs, $listSet, index, $dup(item));

export const slice = (xs, start, end) =>
  xs.h === undefined ? $listSlice(xs, start, end) : $lend(xs, $listSliceOwned, start, end);

export const take = (xs, count) => slice(xs, 0, count);

export const drop = (xs, count) => slice(xs, count, xs.n);

export const split_at = (xs, count) => {
  // The front takes its counts before the cut gives up those of `xs`.
  const front = $listSlice(xs, 0, count);
  const back = drop(xs, count);
  const halves = new $T2(front, back);
  if ($flagged(front) || $flagged(back)) halves.h = 1;
  return halves;
};

export const unique = (xs) => {
  const seen = $hashSet();
  const kept = $listToArray(xs).filter((item) => seen.add(item));
  return kept.length === xs.n ? $dup(xs) : $listOfBorrowed(kept);
};

export const sort_with = (xs, by) =>
  xs.n < 2 ? $dup(xs) : $listOfBorrowed($sortWith($listToArray(xs), by));

export function* sort_with$s(xs, by) {
  return xs.n < 2 ? $dup(xs) : $listOfBorrowed(yield* $sortWith$s($listToArray(xs), by));
}
