// Standard input: one reader for the program, which `io::read_line` and the
// handles of `file::stdin` share (D-823, D-1071).

import { $builtin, $flushBeforeRead, $givenInput, $isBrowser, $readInput } from "./host.mjs";
import { DiskInput } from "./disk.mjs";
import { streamFailure } from "./ioerror.mjs";
import { ended, LineReader } from "./reader.mjs";
import { $room } from "./rt.mjs";
import { checkCancel, current } from "./sched.mjs";
import { Alive, StreamInput, Waiters } from "./stream.mjs";

/** What `run` was given, read chunk by chunk as fibers ask for it. */
class GivenInput {
  constructor() {
    this.buffer = new LineReader();
    this.waiters = new Waiters(new Alive(null));
    this.reading = false;
  }

  read(take, op) {
    checkCancel();
    $room();
    if (this.waiters.first() === null) {
      const result = take(this.buffer);
      if (result !== null) return result;
    }
    const pending = this.waiters.park(current(), take, op);
    this.fill();
    return pending;
  }

  fill() {
    if (this.reading || this.waiters.first() === null) return;
    this.reading = true;
    $readInput((e, bytes) => {
      this.reading = false;
      if (e !== null) this.buffer.finish(streamFailure(e));
      else if (bytes === null) this.buffer.finish(ended);
      else this.buffer.push(bytes);
      for (;;) {
        const waiter = this.waiters.first();
        if (waiter === null) break;
        const result = waiter.want(this.buffer);
        if (result === null) break;
        this.waiters.wake(waiter, result);
      }
      this.fill();
    });
  }
}

/**
 * Whether the descriptor 0 is a pipe of Windows, of which `fstat` says only
 * that it is no file, as of a device such as NUL. The host makes a socket of
 * a pipe alone.
 */
const isWindowsPipe = (found) =>
  globalThis.process.platform === "win32" &&
  !found.isFile() &&
  globalThis.process.stdin instanceof $builtin("net").Socket;

/** The host's standard input, by what the descriptor 0 is. */
const hostInput = () => {
  const fs = $builtin("fs");
  let found;
  try {
    found = fs.fstatSync(0);
  } catch (e) {
    // Only the host's calls throw an error with a code.
    if (e.code === undefined) throw e;
    // Closed when the program started: at its end (D-474).
    return { read: (take) => take(atEnd()) };
  }
  if (found.isFIFO() || found.isSocket() || $builtin("tty").isatty(0) || isWindowsPipe(found)) {
    const { stdin } = globalThis.process;
    return new StreamInput(stdin, new Alive(stdin), streamFailure, false);
  }
  // A file or a device such as /dev/null, which do not keep a reader waiting.
  return new DiskInput(0, streamFailure, found.isFile(), false);
};
const atEnd = () => {
  const buffer = new LineReader();
  buffer.finish(ended);
  return buffer;
};

let source = null;
let given = null;

/** The program's standard input. Each `run` has its own. */
const input = () => {
  const now = $givenInput();
  if (source === null || now !== given) {
    given = now;
    source = now !== null || $isBrowser ? new GivenInput() : hostInput();
  }
  return source;
};

const takeLine = (buffer) => buffer.line();

/**
 * The next line, after standard output is flushed (D-346). It may wait, as the
 * operation `op`.
 */
export const readLine = (op) => {
  $flushBeforeRead();
  return input().read(takeLine, op);
};

/** The next bytes, at most `limit`, as `readLine`. */
export const readBytes = (limit, op) => {
  $flushBeforeRead();
  return input().read((buffer) => buffer.bytes(limit), op);
};

/**
 * Gives a child that inherits standard input the bytes that were read ahead
 * and that the program has not taken, when the input is a file (D-1921).
 */
export const shareInput = () => {
  if ($givenInput() === null && source instanceof DiskInput) source.share();
};
