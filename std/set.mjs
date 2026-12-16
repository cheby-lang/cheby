// The kernels of `std::set` (D-484). runtime-js/map.mjs has the sets.

import {
  $EmptySet, $mapHas, $mapKeys, $mapRemove, $setFromList, $setGet, $setInsert,
} from "../runtime-js/map.mjs";

const empty = () => $EmptySet;
export { empty as new };

export const from_list = $setFromList;
export const size = (s) => s.n;
export const is_empty = (s) => s.n === 0;
export const contains = $mapHas;
export const insert = $setInsert;
export const remove = $mapRemove;
export const to_list = $mapKeys;
export const sys_get = $setGet;
