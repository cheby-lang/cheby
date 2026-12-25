// Waiting on the host's streams: sockets, the pipes of a child process and
// standard input. A stream here belongs to one handle, and its operations
// run in the order in which fibers asked for them, reads apart from writes
// as on native (net.md, "Several fibers, one connection").
//
// A cancelled read takes nothing: bytes go from the buffer to a read that
// still waits. The host stays alive only while a fiber waits, so that it
// falls idle when no fiber can go on (D-2271).

import { $ok, $room } from "./rt.mjs";
import { checkCancel, current, onEnd, park, wake } from "./sched.mjs";
import { BLOCK, ended, LineReader } from "./reader.mjs";

/** `Ok(Nil)`, shared. */
export const done = $ok(undefined);

/** What the program opened and nobody closed. It ends with the program (D-1917). */
export class Opened {
  constructor() {
    this.all = new Set();
    this.watching = false;
  }
  add(x) {
    this.all.add(x);
    if (this.watching) return;
    this.watching = true;
    onEnd(() => {
      this.watching = false;
      for (const y of [...this.all]) y.stop();
      this.all.clear();
    });
  }
  delete(x) {
    this.all.delete(x);
  }
}

/**
 * Keeps the host alive while something holds it: `target` is a host object
 * with `ref` and `unref`, or null.
 */
export class Alive {
  constructor(target) {
    this.target = target;
    this.holders = 0;
    target?.unref?.();
  }
  hold() {
    if (this.holders++ === 0) this.target?.ref?.();
  }
  release() {
    if (--this.holders === 0) this.target?.unref?.();
  }
}

/** Fibers in the order in which they wait, each of which keeps `alive` alive. */
export class Waiters {
  constructor(alive) {
    this.alive = alive;
    /** Each with the token `w` of its wait and `want`, what it waits for. */
    this.list = [];
  }

  /**
   * Parks the running fiber with the token `w`, and returns what the kernel
   * returns. `op` is its operation's name. `cancelled` runs when the wait
   * was cancelled, after the fiber has left the list.
   */
  park(w, want, op, cancelled = null) {
    const waiter = { w, want };
    this.list.push(waiter);
    this.alive.hold();
    return park(() => {
      this.remove(waiter);
      if (cancelled !== null) cancelled();
    }, op);
  }

  remove(waiter) {
    const at = this.list.indexOf(waiter);
    if (at < 0) return;
    this.list.splice(at, 1);
    this.alive.release();
  }

  /**
   * The first fiber that still waits, or null. A cancelled one stays in the
   * list until it runs again, and must get nothing.
   */
  first() {
    while (this.list.length > 0) {
      const waiter = this.list[0];
      // FRESH or PARKED: it can still be woken.
      if (waiter.w.state <= 1) return waiter;
      this.remove(waiter);
    }
    return null;
  }

  /** Gives `result` to `waiter`. */
  wake(waiter, result) {
    this.remove(waiter);
    wake(waiter.w, result);
  }

  /** Gives `result` to every fiber. */
  wakeAll(result) {
    for (const waiter of [...this.list]) this.wake(waiter, result);
  }
}

/** A host's bytes as a plain `Uint8Array`. */
const plain = (data) => new Uint8Array(data.buffer, data.byteOffset, data.byteLength);

/**
 * The reading side of the host's stream `stream`. `fail` turns the host's
 * error into an `Err`. With `ahead` it reads on while nobody waits, until
 * a block is there.
 */
export class StreamInput {
  constructor(stream, alive, fail, ahead) {
    this.stream = stream;
    this.ahead = ahead;
    this.buffer = new LineReader();
    this.waiters = new Waiters(alive);
    /** What every operation gives once the handle is closed. */
    this.closed = null;
    /** Whether the stream has told what follows its last byte. */
    this.over = false;
    this.flowing = false;
    stream.pause();
    stream.on("data", (data) => {
      if (this.closed !== null) return;
      this.buffer.push(plain(data));
      this.serve();
      // A child's end makes the host read its pipes.
      if (!this.flowing) stream.pause();
    });
    const finish = (last) => {
      if (this.over) return;
      this.over = true;
      this.buffer.finish(last);
      this.serve();
    };
    stream.on("end", () => finish(ended));
    stream.on("error", (e) => finish(fail(e)));
    stream.on("close", () => finish(ended));
    if (ahead) this.flow();
  }

  /**
   * The result of `take` on the buffer, which gives null while it needs more
   * bytes. It waits for them, as the operation `op`.
   */
  read(take, op) {
    checkCancel();
    $room();
    if (this.closed !== null) return this.closed;
    if (this.waiters.first() === null) {
      const result = this.take(take);
      if (result !== null) {
        this.flow();
        return result;
      }
    }
    const pending = this.waiters.park(current(), take, op, () => this.flow());
    this.flow();
    return pending;
  }

  take(take) {
    const result = take(this.buffer);
    // The end stays: each later read meets it again. A failure is told once.
    if (this.over && this.buffer.last === null) this.buffer.finish(ended);
    return result;
  }

  /** Gives what the buffer holds to the fibers that wait. */
  serve() {
    for (;;) {
      const waiter = this.waiters.first();
      if (waiter === null) break;
      const result = this.take(waiter.want);
      if (result === null) break;
      this.waiters.wake(waiter, result);
    }
    this.flow();
  }

  /** Lets the stream flow while its bytes are wanted. */
  flow() {
    if (this.over || this.closed !== null) return;
    const wanted =
      this.waiters.first() !== null || (this.ahead && this.buffer.length < BLOCK);
    if (wanted === this.flowing) return;
    this.flowing = wanted;
    if (wanted) this.stream.resume();
    else this.stream.pause();
  }

  /** Ends the reading side: every operation gives `result` from now on. */
  close(result) {
    if (this.closed !== null) return;
    this.closed = result;
    this.waiters.wakeAll(result);
    this.buffer.clear();
  }
}

/**
 * How much one call gives the system. While a socket's buffer has any room,
 * Windows takes a piece of any size, so a long write would never wait there
 * (D-3151).
 */
const PIECE = globalThis.process?.platform === "win32" ? 65_536 : Infinity;

/**
 * The writing side of the host's stream `stream`. It gives the host one
 * operation at a time, so one that is cancelled while it waits for its turn
 * has done nothing.
 */
export class StreamOutput {
  constructor(stream, alive, fail) {
    this.stream = stream;
    this.fail = fail;
    this.waiters = new Waiters(alive);
    this.closed = null;
    /** The `Err` of a write that failed. Nothing is written after it. */
    this.failed = null;
    /** Whether the stream's end is written. */
    this.ended = false;
    /** Whether the host has an operation, and the fiber that waits for it. */
    this.busy = false;
    this.owner = null;
    stream.on("error", (e) => {
      this.failed ??= fail(e);
    });
    stream.on("close", () => {
      this.failed ??= fail(BROKEN);
      // The host may call back for no write that it dropped.
      this.waiters.wakeAll(this.failed);
    });
  }

  /** Writes all of `data`, bytes, behind the operations before it. */
  write(data, op) {
    const { stream } = this;
    return this.start(op, (callback) => {
      if (data.length === 0) return done;
      let from = 0;
      const next = (e) => {
        while (!e && from < data.length) {
          if (this.ended || stream.destroyed) return this.fail(this.reason(BROKEN));
          const piece = data.subarray(from, from + PIECE);
          from += piece.length;
          let isTaken = false;
          stream.write(piece, (e) => {
            if (!isTaken) next(e);
          });
          // The system took all of it at once. The host calls back later.
          isTaken = stream.writableLength === 0 && !stream.errored;
          if (!isTaken) return null;
        }
        callback(e);
        return done;
      };
      return next(null);
    });
  }

  /** What the system said, for an `e` with which the host tells that it gave up. */
  reason(e) {
    return e.syscall === undefined ? (this.stream.errored ?? BROKEN) : e;
  }

  /** Closes the writing side behind the operations before it. */
  end(op) {
    return this.start(op, (callback) => {
      if (this.ended) return done;
      if (this.stream.destroyed) return this.fail(this.reason(BROKEN));
      this.ended = true;
      this.stream.end(callback);
      return null;
    });
  }

  /** Runs an operation when its turn comes, and waits until it is done. */
  start(op, run) {
    checkCancel();
    $room();
    if (this.closed !== null) return this.closed;
    if (this.busy || this.waiters.first() !== null) {
      return this.waiters.park(current(), run, op);
    }
    const result = this.begin(run);
    if (result !== null) return result;
    const pending = this.waiters.park(current(), run, op);
    this.owner = this.waiters.list.at(-1);
    return pending;
  }

  /**
   * The result of `run`, or null while the host works on it. `run` gets the
   * host's callback, and returns a result when it need not wait for that.
   */
  begin(run) {
    if (this.failed !== null) return this.failed;
    let isOver = false;
    this.busy = true;
    const result = run((e) => {
      if (isOver) return;
      isOver = true;
      this.busy = false;
      if (e) this.failed ??= this.fail(this.reason(e));
      const { owner } = this;
      this.owner = null;
      if (owner !== null) this.waiters.wake(owner, e ? this.failed : done);
      this.next();
    });
    if (isOver) return this.failed ?? done;
    if (result === null) return null;
    isOver = true;
    this.busy = false;
    return result;
  }

  /** Begins the operation whose turn it is. */
  next() {
    while (!this.busy) {
      const waiter = this.waiters.first();
      if (waiter === null) return;
      const result = this.begin(waiter.want);
      if (result === null) this.owner = waiter;
      else this.waiters.wake(waiter, result);
    }
  }

  close(result) {
    if (this.closed !== null) return;
    this.closed = result;
    this.waiters.wakeAll(result);
  }
}

/** What the system says of a write to a side that is closed. */
const BROKEN = { code: "EPIPE" };
