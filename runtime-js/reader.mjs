// The buffer behind standard input, files that are read and the output of a
// child process: it takes blocks of bytes as they arrive and gives lines or
// bytes. It never waits. Every result has the form that the kernels return,
// `Ok(Some(…))`, `Ok(None)` at the end, or `Err`.

import { $None, $ok, $some } from "./rt.mjs";
import { $bytes } from "./bytes.mjs";
import { invalidData } from "./ioerror.mjs";

/** The size of a block, as native reads it. */
export const BLOCK = 65_536;

/** The end of the input. */
export const ended = $ok($None);

const nothing = new Uint8Array(0);
const strict = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** The text of `data`, or null when it is not UTF-8. A byte order mark stays. */
export const decode = (data) => {
  try {
    return strict.decode(data);
  } catch (e) {
    if (e instanceof TypeError) return null;
    throw e;
  }
};

const LF = 10;
const CR = 13;

export class LineReader {
  constructor() {
    /** The bytes. Those from `start` on are unread. */
    this.data = nothing;
    this.start = 0;
    /** The memory of `data` when it is the reader's own and may have room. */
    this.store = nothing;
    /** Up to here no unread byte is a line feed. */
    this.searched = 0;
    /**
     * What follows the bytes, when the input has told: `ended` or an
     * `Err`. One read takes it, so a file that grew can be read further.
     */
    this.last = null;
  }

  /** The number of unread bytes. */
  get length() {
    return this.data.length - this.start;
  }

  /** Adds `block`, which the reader keeps and nobody changes. */
  push(block) {
    if (block.length === 0) return;
    const unread = this.length;
    if (unread === 0) {
      this.data = block;
      this.store = nothing;
      this.start = this.searched = 0;
      return;
    }
    const end = this.data.length;
    if (this.store.length - end < block.length) {
      // Doubling keeps the cost of a long line linear.
      const grown = new Uint8Array((unread + block.length) * 2);
      grown.set(this.data.subarray(this.start));
      grown.set(block, unread);
      this.store = grown;
      this.searched -= this.start;
      this.start = 0;
      this.data = grown.subarray(0, unread + block.length);
    } else {
      this.store.set(block, end);
      this.data = this.store.subarray(0, end + block.length);
    }
  }

  /** Records what follows the bytes: `ended` or an `Err`. */
  finish(last) {
    this.last = last;
  }

  /** Drops the unread bytes. */
  clear() {
    this.data = this.store = nothing;
    this.start = this.searched = 0;
  }

  /** The next line without its ending, or null when more bytes are needed. */
  line() {
    const at = this.data.indexOf(LF, this.searched);
    if (at >= 0) {
      const { data, start } = this;
      const stop = at > start && data[at - 1] === CR ? at - 1 : at;
      const text = decode(data.subarray(start, stop));
      this.start = this.searched = at + 1;
      return text === null ? invalidData : $ok($some(text));
    }
    this.searched = this.data.length;
    if (this.last === null) return null;
    const last = this.last;
    const rest = this.data.subarray(this.start);
    this.last = null;
    this.clear();
    // A failure takes the unfinished line with it.
    if (last !== ended || rest.length === 0) return last;
    const text = decode(rest);
    return text === null ? invalidData : $ok($some(text));
  }

  /** At least one byte and at most `limit`, or null when none is there. */
  bytes(limit) {
    if (this.length === 0) {
      const last = this.last;
      this.last = null;
      return last;
    }
    const stop = Math.min(this.data.length, this.start + Math.max(limit, 1));
    // A copy, so that a few bytes do not keep a whole block.
    const part = new Uint8Array(this.data.subarray(this.start, stop));
    this.start = stop;
    if (this.searched < stop) this.searched = stop;
    return $ok($some($bytes(part)));
  }

  /**
   * Every unread byte once the input has ended, as an array, or its `Err`,
   * or null before the end.
   */
  all() {
    const { last } = this;
    if (last === null) return null;
    const rest = this.data.subarray(this.start);
    this.last = null;
    this.clear();
    return last === ended ? rest : last;
  }
}
