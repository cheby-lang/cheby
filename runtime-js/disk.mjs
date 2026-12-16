// Reading a file that is open in the host, through synchronous calls
// (D-2273): the handles of std::file, and standard input when it is a file.

import { $builtin } from "./host.mjs";
import { BLOCK, ended, LineReader } from "./reader.mjs";

const fs = $builtin("fs");

/** Where the offset of the descriptor `fd` is, or null when the host does not tell. */
const offsetOf = (fd) => {
  try {
    return Number(/^pos:\s*(\d+)/m.exec(fs.readFileSync("/proc/self/fdinfo/" + fd, "latin1"))[1]);
  } catch {
    return null;
  }
};

/**
 * The reading side of the descriptor `fd`, with a buffer.
 *
 * A child process that gets the descriptor must start at the first byte that
 * the program has not read (D-1909), and the host has no call that moves a
 * descriptor's offset back. So the reads name their place in the file and
 * leave the offset where it is, and `share` moves it forward, by reading up
 * to that byte.
 */
export class DiskInput {
  /**
   * `fail` turns the host's error into an `Err`. `fresh` tells that the
   * descriptor was just opened, so its offset is 0.
   */
  constructor(fd, fail, regular, fresh) {
    this.fd = fd;
    this.fail = fail;
    this.regular = regular;
    this.shared = false;
    this.buffer = new LineReader();
    /** The descriptor's own offset, or null when it is unknown. */
    this.offset = !regular ? null : fresh ? 0 : offsetOf(fd);
    /** Where the next block starts. Null reads at the offset and moves it. */
    this.next = this.offset;
  }

  /** Reads one block, or records the end or the failure. */
  fill() {
    if (this.shared) {
      this.shared = false;
      // A child moved the offset.
      if (this.regular) this.next = this.offset = offsetOf(this.fd);
    }
    const block = new Uint8Array(BLOCK);
    let n;
    try {
      n = read(this.fd, block, this.next);
    } catch (e) {
      // Only the host's calls throw an error with a code.
      if (e.code === undefined) throw e;
      this.buffer.clear();
      this.buffer.finish(this.fail(e));
      return;
    }
    if (n === 0) {
      this.buffer.finish(ended);
      return;
    }
    if (this.next !== null) this.next += n;
    this.buffer.push(n === BLOCK ? block : block.subarray(0, n));
  }

  /**
   * The result of `take` on the buffer, which gives null while it needs more
   * bytes.
   */
  read(take) {
    for (;;) {
      const result = take(this.buffer);
      if (result !== null) return result;
      this.fill();
    }
  }

  /**
   * Moves the descriptor's offset to the first unread byte and forgets the
   * buffer, for a child that shares the descriptor. It returns false, and
   * changes nothing, when bytes were read and cannot be given back.
   */
  share() {
    const unread = this.buffer.length;
    if (this.next === null) {
      if (unread > 0) return false;
    } else {
      let left = this.next - unread - this.offset;
      const skipped = new Uint8Array(Math.min(left, BLOCK));
      while (left > 0) {
        const n = read(this.fd, left < BLOCK ? skipped.subarray(0, left) : skipped, null);
        if (n === 0) break;
        left -= n;
      }
    }
    this.buffer.clear();
    this.buffer.finish(null);
    this.next = null;
    this.shared = true;
    return true;
  }
}

const read = (fd, block, at) => {
  for (;;) {
    try {
      return fs.readSync(fd, block, 0, block.length, at);
    } catch (e) {
      if (e.code === "EAGAIN") Atomics.wait(still, 0, 0, 2);
      else if (e.code === "EOF") return 0;
      else if (e.code !== "EINTR") throw e;
    }
  }
};
const still = fs === null ? null : new Int32Array(new SharedArrayBuffer(4));
