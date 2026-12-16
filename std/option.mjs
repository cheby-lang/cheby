// The kernel of `std::option` (D-1647).

import { $panic } from "../runtime-js/rt.mjs";

/** The panic of `option::expect` and `result::expect` at the place of their call. */
export const panic_at = (message, path, line, column) =>
  $panic(0, message, `${path}:${line}:${column}`);
