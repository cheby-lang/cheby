// The kernels of std::file, over the host's synchronous calls (D-2273). Only
// a read of standard input waits.

import { $builtin, $isBrowser, $tempRoot, $writeBytes, $writeOut, $writeErr } from "../runtime-js/host.mjs";
import { $bytes, $u8 } from "../runtime-js/bytes.mjs";
import { DiskInput } from "../runtime-js/disk.mjs";
import {
  ALREADY_EXISTS,
  closed,
  failure,
  fileKind,
  invalidData,
  invalidInput,
  IS_A_DIRECTORY,
  NOT_A_DIRECTORY,
  NOT_FOUND,
  osFailure,
  PERMISSION_DENIED,
  streamFailure,
  unsupported,
} from "../runtime-js/ioerror.mjs";
import { $listOf } from "../runtime-js/list.mjs";
import { decode } from "../runtime-js/reader.mjs";
import { $Handle, $f, $ok, $panic, $world } from "../runtime-js/rt.mjs";
import { $unknown } from "../runtime-js/report.mjs";
import { checkMade, decide, inTurn } from "../runtime-js/sched.mjs";
import { readBytes, readLine } from "../runtime-js/stdin.mjs";

const fs = $builtin("fs");
const done = $ok(undefined);

// Handles

/** The handle `file::File`: a file on disk, or one of the standard streams. */
export class File extends $Handle {
  constructor(fd, input, std) {
    super();
    /** The descriptor, and the stream's number for a standard stream. */
    this.fd = fd;
    /** The reading side of a file opened for reading, or null. */
    this.input = input;
    /** Whether it is a standard stream, whose descriptor never closes (D-1071). */
    this.std = std;
    // A case of a property may use the standard streams of the code around it.
    if (std) this.made = undefined;
    this.closed = false;
  }
  $free() {
    if (this.closed || this.std) return;
    this.closed = true;
    try {
      fs.closeSync(this.fd);
    } catch {
      // Nobody is left to tell.
    }
  }
}
File.prototype.$name = "File";

/** The flags for the modes of `sys_open`: read, create, append, create new. */
const FLAGS = ["r", "w", "a", "wx"];

export const sys_open = (path, mode) =>
  onPath(path, () => {
    const fd = fs.openSync(path, FLAGS[mode]);
    if (mode !== 0) return $f($ok(new File(fd, null, false)));
    const found = fs.fstatSync(fd);
    if (found.isDirectory()) {
      fs.closeSync(fd);
      return failure(IS_A_DIRECTORY);
    }
    return $f($ok(new File(fd, new DiskInput(fd, osFailure, found.isFile(), true), false)));
  }, directoryFirst);

export const sys_std_stream = (which) => new File(which, null, true);

export const sys_close = (file) => {
  checkMade(file);
  if (file.closed) return closed;
  if (file.std) {
    file.closed = true;
    return done;
  }
  try {
    fs.closeSync(file.fd);
  } catch (e) {
    // Only the host's calls throw an error with a code.
    if (e.code === undefined) throw e;
    // The descriptor is gone all the same.
    file.closed = true;
    return e.code === "EINTR" ? done : osFailure(e);
  }
  file.closed = true;
  return done;
};

/** Whether `file` is the handle of standard input. */
const isStdin = (file) => file.std && file.fd === 0;

const takeLine = (buffer) => buffer.line();

export const sys_read_line = (file) => {
  checkMade(file);
  if (file.closed) return closed;
  if (file.input !== null) return file.input.read(takeLine);
  if (!isStdin(file)) return invalidInput;
  return decide("file::read_line", null, () => inTurn(readLine("file::read_line")));
};

export const sys_read_bytes = (file, limit) => {
  checkMade(file);
  if (file.closed) return closed;
  if (file.input !== null) return file.input.read((buffer) => buffer.bytes(limit));
  if (!isStdin(file)) return invalidInput;
  return decide("file::read_bytes", null, () => inTurn(readBytes(limit, "file::read_bytes")));
};

/** Writes `text` at once, all of it, so nothing is left to write later (D-994). */
export const sys_write = (file, text) => {
  checkMade(file);
  if (file.closed) return closed;
  if (file.input !== null || isStdin(file)) return invalidInput;
  if (file.std) {
    const e = file.fd === 1 ? $writeOut(text) : $writeErr(text);
    return e === null ? done : streamFailure(e);
  }
  return writeAll(file.fd, encoder.encode(text));
};

export const sys_write_bytes = (file, data) => {
  checkMade(file);
  if (file.closed) return closed;
  if (file.input !== null || isStdin(file)) return invalidInput;
  if (file.std) {
    const e = $writeBytes(file.fd, $u8(data));
    return e === null ? done : streamFailure(e);
  }
  return writeAll(file.fd, $u8(data));
};

const encoder = new TextEncoder();

const writeAll = (fd, data) => {
  let at = 0;
  while (at < data.length) {
    try {
      at += fs.writeSync(fd, data, at, data.length - at);
    } catch (e) {
      if (e.code === undefined) throw e;
      if (e.code !== "EINTR") return osFailure(e);
    }
  }
  return done;
};

// Paths

/**
 * The outcome of `run`, which uses `path`. `kind` gives the failure of the
 * host's error `e` where std::file reads it in another way (D-981).
 */
const onPath = (path, run, kind = osFailure) => {
  if ($isBrowser) return unsupported;
  if (path.includes("\0")) return invalidInput;
  try {
    return run(path);
  } catch (e) {
    // Only the host's calls throw an error with a code.
    if (e.code === undefined) throw e;
    return kind(e, path);
  }
};

/** macOS says of a directory that it is not permitted. */
const directoryFirst = (e, path) => {
  if (fileKind(e) === PERMISSION_DENIED && isDirectory(path)) return failure(IS_A_DIRECTORY);
  return osFailure(e);
};

/** Windows says of a file that no directory is there. */
const fileFirst = (e, path) => {
  if (fileKind(e) === NOT_FOUND && isThere(path)) return failure(NOT_A_DIRECTORY);
  return osFailure(e);
};

const isThere = (path) => {
  try {
    fs.lstatSync(path);
    return true;
  } catch {
    return false;
  }
};

const isDirectory = (path) => {
  try {
    return fs.lstatSync(path).isDirectory();
  } catch {
    return false;
  }
};

export const sys_list_dir = (path) =>
  onPath(path, () => {
    // By the bytes of the names, which is native's order.
    const names = fs.readdirSync(path, { encoding: "buffer" }).sort(globalThis.Buffer.compare);
    const texts = names.map(decode);
    return texts.includes(null) ? invalidData : $ok($listOf(texts));
  });

export const sys_create_dir = (path) =>
  onPath(path, () => {
    fs.mkdirSync(path);
    return done;
  });

export const sys_create_dir_all = (path) =>
  onPath(path, () => {
    createAll(path);
    return done;
  }, (e) => (fileKind(e) === NOT_A_DIRECTORY ? failure(ALREADY_EXISTS) : osFailure(e)));

/** Creates the directory at `path` and those above it that are missing. */
const createAll = (path) => {
  if (path === "") return;
  try {
    fs.mkdirSync(path);
    return;
  } catch (e) {
    if (leadsToDirectory(path)) return;
    if (e.code !== "ENOENT") throw e;
  }
  createAll($builtin("path").dirname(path));
  try {
    fs.mkdirSync(path);
  } catch (e) {
    if (!leadsToDirectory(path)) throw e;
  }
};

const leadsToDirectory = (path) => {
  try {
    return fs.statSync(path).isDirectory();
  } catch {
    return false;
  }
};

export const sys_remove_file = (path) =>
  onPath(path, () => {
    fs.unlinkSync(path);
    return done;
  }, directoryFirst);

export const sys_remove_dir = (path) =>
  onPath(path, () => {
    fs.rmdirSync(path);
    return done;
  }, fileFirst);

export const sys_remove_dir_all = (path) =>
  onPath(path, () => {
    const found = fs.lstatSync(path);
    // A link is removed itself, and never what it leads to (D-1066).
    if (found.isSymbolicLink()) fs.unlinkSync(path);
    else if (!found.isDirectory()) return failure(NOT_A_DIRECTORY);
    else removeTree(globalThis.Buffer.from(path));
    return done;
  });

/** Removes a directory with all that is in it. Names are bytes, so every one is found. */
const removeTree = (path) => {
  const { Buffer } = globalThis;
  for (const name of fs.readdirSync(path, { encoding: "buffer" })) {
    const inner = Buffer.concat([path, Buffer.from("/"), name]);
    unlessGone(() => {
      if (fs.lstatSync(inner).isDirectory()) removeTree(inner);
      else fs.unlinkSync(inner);
    });
  }
  fs.rmdirSync(path);
};

/** Runs `f`. That another process was faster is no failure. */
const unlessGone = (f) => {
  try {
    f();
  } catch (e) {
    if (e.code !== "ENOENT") throw e;
  }
};

export const sys_rename = (oldPath, newPath) =>
  newPath.includes("\0") && !$isBrowser
    ? invalidInput
    : onPath(oldPath, () => {
        fs.renameSync(oldPath, newPath);
        return done;
      });

/** The size, the kind, and the seconds and nanoseconds of the last change. */
export const sys_info = (path) =>
  onPath(path, () => {
    const found = fs.statSync(path, { bigint: true });
    const kind = found.isFile() ? 1 : found.isDirectory() ? 2 : 0;
    const size = Number(found.size);
    // A size that is no `Int` is an overflow, as of any sum (D-2285).
    if (size > Number.MAX_SAFE_INTEGER) $panic(2, undefined, $unknown);
    const billion = 1_000_000_000n;
    const rest = ((found.mtimeNs % billion) + billion) % billion;
    const seconds = (found.mtimeNs - rest) / billion;
    return $ok($listOf([size, kind, Number(seconds), Number(rest)]));
  });

/** How often a new name is tried, as on native. */
const TRIES = 64;

/** A new directory that only the user may enter, under `root`. */
const newDirectory = (root, prefix) => {
  const { sep } = $builtin("path");
  const isWhole = root === "" || root.endsWith("/") || root.endsWith(sep);
  const start = isWhole ? root : root + sep;
  for (let n = 1; ; n++) {
    const [a, b] = globalThis.crypto.getRandomValues(new Uint32Array(2));
    const name = a.toString(16).padStart(8, "0") + b.toString(16).padStart(8, "0");
    const path = start + prefix + name;
    try {
      fs.mkdirSync(path, 0o700);
      return path;
    } catch (e) {
      if (e.code !== "EEXIST" || n === TRIES) throw e;
    }
  }
};

/**
 * A new directory under the temporary root. Those of a case of a property are
 * in one directory, which goes when the case ends (D-2057).
 */
export const sys_create_temp_dir = () =>
  onPath("", () => {
    const { current: world } = $world;
    let root = $tempRoot();
    if (world !== null) root = world.temporary ??= newDirectory(root, "cheby-case-");
    return $ok(newDirectory(root, "cheby-"));
  });
