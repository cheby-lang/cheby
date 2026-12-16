// The kernels of std::io. Files and output are synchronous, and standard
// input waits (D-2273).

import { $eprint, $isBrowser, $print, $writeErr, $writeOut, $builtin } from "../runtime-js/host.mjs";
import { $ok } from "../runtime-js/rt.mjs";
import { $bytes, $u8 } from "../runtime-js/bytes.mjs";
import {
  failure,
  invalidData,
  invalidInput,
  osText,
  OTHER,
  streamFailure,
  unsupported,
} from "../runtime-js/ioerror.mjs";
import { decode } from "../runtime-js/reader.mjs";
import { decide, inTurn } from "../runtime-js/sched.mjs";
import { readLine } from "../runtime-js/stdin.mjs";

const fs = $builtin("fs");
const done = $ok(undefined);

// The standard streams

export const print = (text) => $print(text);
export const println = (text) => $print(text + "\n");
export const eprint = (text) => $eprint(text);
export const eprintln = (text) => $eprint(text + "\n");

const written = (e) => (e === null ? done : streamFailure(e));

export const sys_write_stdout = (text) => written($writeOut(text));
// `_caller` names the function in a report of native's simulated system only.
export const sys_write_stderr = (text, _caller) => written($writeErr(text));

/** Waits for a line of standard input (D-345), in a case inside its turn (D-1841). */
export const sys_read_line = () =>
  decide("io::read_line", null, () => inTurn(readLine("io::read_line")));

// Whole files

/**
 * The outcome of `run`, which uses the file at `path`. A directory is not a
 * matter of permissions, also where the host says so (D-573).
 */
const onFile = (path, run) => {
  if ($isBrowser) return unsupported;
  if (path.includes("\0")) return invalidInput;
  try {
    return run();
  } catch (e) {
    if (e.code === undefined) throw e;
    if ((e.code === "EACCES" || e.code === "EPERM") && isDirectory(path)) {
      return failure(OTHER, osText(e));
    }
    return streamFailure(e);
  }
};

const isDirectory = (path) => {
  try {
    return fs.statSync(path).isDirectory();
  } catch {
    return false;
  }
};

export const sys_read_file = (path) =>
  onFile(path, () => {
    const text = decode(fs.readFileSync(path));
    return text === null ? invalidData : $ok(text);
  });

export const sys_read_file_bytes = (path) =>
  onFile(path, () => {
    const data = fs.readFileSync(path);
    return $ok($bytes(new Uint8Array(data.buffer, data.byteOffset, data.length)));
  });

export const sys_write_file = (path, text) =>
  onFile(path, () => {
    fs.writeFileSync(path, text);
    return done;
  });

export const sys_write_file_bytes = (path, data) =>
  onFile(path, () => {
    fs.writeFileSync(path, $u8(data));
    return done;
  });
