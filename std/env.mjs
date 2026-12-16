// The kernels of std/env.cheby (D-347, D-2274).

import { $None, $ok, $some } from "../runtime-js/rt.mjs";
import { $args, $isBrowser, $programName, $variable } from "../runtime-js/host.mjs";
import { osFailure, unsupported } from "../runtime-js/ioerror.mjs";
import { $listOf } from "../runtime-js/list.mjs";

export const args = () => $listOf([...$args()]);

export const program_name = $programName;

export const get = (name) => {
  const value = $variable(name);
  return value === undefined ? $None : $some(value);
};

export const sys_current_dir = () => {
  if ($isBrowser) return unsupported;
  try {
    return $ok(globalThis.process.cwd().toWellFormed());
  } catch (e) {
    // Only the host's calls throw an error with a code.
    if (e.code === undefined) throw e;
    return osFailure(e);
  }
};
