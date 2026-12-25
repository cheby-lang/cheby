// The kernels of `std::list` (D-484). They borrow their arguments, as native's
// do, and runtime-js/list.mjs has the lists.

import { $dup, $flagged, $None, $some } from "../runtime-js/rt.mjs";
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
