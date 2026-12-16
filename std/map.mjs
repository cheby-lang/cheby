// The kernels of `std::map` (D-484). runtime-js/map.mjs has the maps.

import {
  $EmptyMap, $mapFromList, $mapGet, $mapHas, $mapInsert, $mapKeys, $mapPop, $mapRemove, $mapToList,
  $mapUpsert, $mapUpsert$s, $mapValues,
} from "../runtime-js/map.mjs";

const empty = () => $EmptyMap;
export { empty as new };

export const from_list = $mapFromList;
export const size = (m) => m.n;
export const is_empty = (m) => m.n === 0;
export const get = $mapGet;
export const has_key = $mapHas;
export const insert = $mapInsert;
export const remove = $mapRemove;
export const pop = $mapPop;
export const upsert = $mapUpsert;
export const upsert$s = $mapUpsert$s;
export const keys = $mapKeys;
export const values = $mapValues;
export const to_list = $mapToList;
