// The host: which one it is, its streams, arguments, environment and end.
// Kernels reach Node and Bun only through this file, which gets the host's
// modules at run time, so one file loads in Node, Bun and a browser (D-2252,
// D-2256).
//
// Nothing here waits. Files and output are synchronous (D-2273), and the
// only read of standard input, `readInput`, calls back.

import { $isStackOverflow } from "./rt.mjs";

// Which host it is

const proc = globalThis.process;
const getBuiltin =
  proc !== undefined && proc !== null && typeof proc.getBuiltinModule === "function"
    ? proc.getBuiltinModule
    : null;

/** "node", "bun" or "browser". Everything that is not Node or Bun is a browser. */
export const $host =
  getBuiltin === null ? "browser" : proc.versions.bun === undefined ? "node" : "bun";

/** Whether the host has no files, sockets, processes or streams (D-2274). */
export const $isBrowser = $host === "browser";

/** The host's own module `name`, such as "fs", or null in a browser. */
export const $builtin = (name) => (getBuiltin === null ? null : getBuiltin("node:" + name));

const fs = $builtin("fs");

/** The oldest version that D-2252 and D-2316 promise, by host. */
const OLDEST = { node: [24, 0], bun: [1, 4] };

/**
 * What the host lacks, as the text of an error, or null when it has all the
 * runtime needs (D-2285).
 */
export const $unfit = () => {
  const versions = proc?.versions;
  const name = versions?.bun !== undefined ? "bun" : versions?.node !== undefined ? "node" : null;
  const wanted = "a Cheby program needs Node 24, Bun 1.4 or a browser with ECMAScript 2024";
  if (name !== null) {
    const version = versions[name];
    const [major, minor] = version.split(".").map(Number);
    const [least, part] = OLDEST[name];
    if (getBuiltin === null || major < least || (major === least && minor < part)) {
      return `${wanted}, and this is ${name === "bun" ? "Bun" : "Node"} ${version}`;
    }
  }
  if (
    typeof String.prototype.isWellFormed !== "function" ||
    typeof Promise.withResolvers !== "function" ||
    typeof Array.prototype.toSorted !== "function"
  ) {
    return `${wanted}, and this host is older`;
  }
  return null;
};

// What `run` replaced (D-2254)

/** The options of the running program. A field that is null is the host's own. */
const given = { stdin: null, args: null, env: null, name: "" };

/**
 * Sets what the program sees of its host. `stdout` and `stderr` are functions
 * that take text, `stdin` is text, bytes or an iterable of them, and each may
 * be undefined for the host's own.
 */
export const $configure = (options, name) => {
  out.sink = options.stdout === undefined ? hostSink(1) : givenSink(options.stdout);
  err.sink = options.stderr === undefined ? hostSink(2) : givenSink(options.stderr);
  out.text = "";
  out.reported = false;
  given.stdin = options.stdin === undefined ? null : chunksOf(options.stdin);
  given.args = options.args === undefined ? null : options.args.map(toText);
  given.env = options.env === undefined ? null : options.env;
  given.name = name;
};

const toText = (x) => String(x).toWellFormed();

// The end of the program

/**
 * The program ends with `status`, wherever it is. It is no `Error` and no panic:
 * no scope catches it, and only the scheduler's driver ends it (D-2272).
 */
export class $Exit {
  constructor(status) {
    this.status = status;
  }
}

/** Ends the program with `status`, with no flush (D-306). */
export const $terminate = (status) => {
  throw new $Exit(status);
};

/**
 * Ends the program as `process::exit` does: standard output is flushed, and a
 * status outside 0 to 255 is 255 (D-709, D-1022).
 */
export const $exit = (status) => {
  if ($flushOut() !== null) $terminate(1);
  $terminate(status >= 0 && status <= 255 ? status : 255);
};

/** Ends the host's process, in `main.mjs`. A browser's page has none to end. */
export const $endProcess = (status) => {
  if (!$isBrowser) proc.exit(status);
};

// Output

/**
 * Writes all of `text` to the descriptor `fd`, and returns null or the
 * system's error. A descriptor that was closed when the program started takes
 * everything (D-474). One that does not block and is full is waited for, since
 * another process may have made the shared pipe or terminal so. Only the
 * system's errors have a code: any other, such as that of a full stack, is no
 * failed write and goes on.
 */
const writeAll = (fd, text) => {
  let rest = text;
  let left = -1;
  for (;;) {
    try {
      const n = fs.writeSync(fd, rest);
      if (left < 0) left = Buffer.byteLength(text);
      left -= n;
      if (left <= 0) return null;
      if (typeof rest === "string") rest = Buffer.from(rest);
      rest = rest.subarray(n);
    } catch (e) {
      if (e.code === "EAGAIN") Atomics.wait(still, 0, 0, 2);
      else if (e.code === "EBADF") return null;
      else if (e.code === undefined) throw e;
      else if (e.code !== "EINTR") return e;
    }
  }
};
const still = $isBrowser ? null : new Int32Array(new SharedArrayBuffer(4));
const Buffer = globalThis.Buffer;

/**
 * A stream's sink: `write` takes text and returns null or the error, and
 * `end` is called once when the program ends.
 */
const hostSink = (fd) =>
  $isBrowser
    ? consoleSink(fd === 1 ? "log" : "error")
    : { write: (text) => writeAll(fd, text), end: () => {}, takesBytes: true, isHost: true };

/** One call of the console per finished line (D-2274). */
const consoleSink = (method) => {
  let rest = "";
  return {
    write: (text) => {
      const lines = (rest + text).split("\n");
      rest = lines.pop();
      for (const line of lines) globalThis.console[method](line);
      return null;
    },
    end: () => {
      if (rest !== "") globalThis.console[method](rest);
      rest = "";
    },
  };
};

/** A function that `run` was given. Its throw is a failed write, except for a full stack. */
const givenSink = (f) => ({
  write: (text) => {
    try {
      f(text);
      return null;
    } catch (e) {
      if ($isStackOverflow(e)) throw e;
      return e instanceof Error ? e : new Error(String(e));
    }
  },
  end: () => {},
});

/**
 * Standard output: its sink, the text of the unfinished line (D-346), and
 * whether the last thing that happened is a failure that
 * `io::write_stdout` returned (D-574).
 */
const out = { sink: null, text: "", reported: false, isCaptured: false };
/** Standard error, which has no buffer. */
const err = { sink: null };
out.sink = hostSink(1);
err.sink = hostSink(2);

/** An unfinished line of this length is written, as native's buffer is. */
const LONGEST = 1024;

/** Adds text to standard output and writes the finished lines. */
const put = (text) => {
  const end = text.lastIndexOf("\n") + 1;
  if (end === 0) {
    out.text += text;
    return out.text.length < LONGEST ? null : flush();
  }
  const line = out.text === "" && end === text.length ? text : out.text + text.slice(0, end);
  const rest = text.slice(end);
  // Until the line is written nothing changes, since the stack may be full.
  const e = out.sink.write(line);
  out.text = rest;
  return e;
};

const flush = () => {
  if (out.text === "") return null;
  const e = out.sink.write(out.text);
  out.text = "";
  return e;
};

/**
 * Writes `text` for `print` and `println`. A failure ends the program with status
 * 1 and prints nothing (D-306).
 */
export const $print = (text) => {
  out.reported = false;
  if (put(text) !== null) $terminate(1);
};

/** `$print` for standard error. */
export const $eprint = (text) => {
  if (err.sink.write(text) !== null) $terminate(1);
};

/**
 * Writes `text` to standard output and flushes it, for `io::write_stdout`. It
 * returns null or the host's error, after which a failing flush is no second
 * failure until text is added (D-365, D-574).
 */
export const $writeOut = (text) => {
  let e = put(text);
  if (e === null) e = flush();
  out.reported = e !== null;
  return e;
};

/** Writes `text` to standard error and returns null or the host's error. */
export const $writeErr = (text) => err.sink.write(text);

/**
 * Writes the bytes `data` at once to standard output, the stream 1, after
 * what its buffer holds, or to standard error, the stream 2, for the handles
 * of `file::stdout` and `file::stderr` (D-1071). It returns null or the
 * host's error. A sink that takes text gets a split character when its last
 * byte comes.
 */
export const $writeBytes = (fd, data) => {
  const stream = fd === 1 ? out : err;
  let e = fd === 1 ? flush() : null;
  if (e === null) {
    const { sink } = stream;
    const isText = !sink.takesBytes;
    if (isText) stream.decoder ??= new TextDecoder("utf-8", { ignoreBOM: true });
    e = sink.write(isText ? stream.decoder.decode(data, { stream: true }) : data);
  }
  if (fd === 1) out.reported = e !== null;
  return e;
};

/** Whether what the program writes to the stream `fd` goes to the host's descriptor. */
export const $writesToHost = (fd) => (fd === 1 ? out : err).sink.isHost === true;

/** Flushes standard output and returns null or the host's error (D-574). */
export const $flushOut = () => {
  const e = flush();
  return out.reported ? null : e;
};

/**
 * Flushes standard output before standard input is read and before a child
 * starts (D-346, D-1916). A failure ends the program (D-306).
 */
export const $flushBeforeRead = () => {
  if ($flushOut() !== null) $terminate(1);
};

/** Ends both streams when the program has ended. Null, or the flush's error. */
export const $endStreams = () => {
  const e = $flushOut();
  out.sink.end();
  err.sink.end();
  return e;
};

/**
 * Sends what the program writes to other functions, for a test whose output
 * is captured (D-723), and returns a function that undoes it. With
 * `takesBytes` the functions get what the program writes as bytes as it is.
 */
export const $capture = (stdout, stderr, takesBytes = false) => {
  const saved = [out.sink, err.sink, out.text, out.reported, out.isCaptured];
  out.sink = { ...givenSink(stdout), takesBytes };
  err.sink = { ...givenSink(stderr), takesBytes };
  out.text = "";
  out.reported = false;
  out.isCaptured = true;
  return () => {
    flush();
    [out.sink, err.sink, out.text, out.reported, out.isCaptured] = saved;
  };
};

/** Whether `$capture` is in force, so that a case can drop its own output. */
export const $isCaptured = () => out.isCaptured;

// Input

/** How many bytes one read of standard input asks for, as native does. */
const CHUNK = 64 * 1024;

const encoder = new TextEncoder();
const toBytes = (x) =>
  typeof x === "string"
    ? encoder.encode(x)
    : x instanceof Uint8Array
      ? x
      : new Uint8Array(
          ArrayBuffer.isView(x) ? x.buffer.slice(x.byteOffset, x.byteOffset + x.byteLength) : x,
        );

/** The iterator of the chunks of a given standard input. */
const chunksOf = (input) => {
  if (typeof input === "string" || ArrayBuffer.isView(input) || input instanceof ArrayBuffer) {
    return [input][Symbol.iterator]();
  }
  if (typeof input[Symbol.asyncIterator] === "function") return input[Symbol.asyncIterator]();
  if (typeof input.getReader === "function") {
    // A ReadableStream, which not every browser can iterate.
    const reader = input.getReader();
    return { next: () => reader.read() };
  }
  return input[Symbol.iterator]();
};

/**
 * Reads the next chunk of standard input and calls `done(error, bytes)` once,
 * in a later host task or microtask: the error or null, and the bytes, or
 * null at the end. One read is under way at a time.
 */
export const $readInput = (done) => {
  if (given.stdin !== null) {
    const step = async () => toChunk(await given.stdin.next());
    step().then(
      (bytes) => done(null, bytes),
      (e) => done(e instanceof Error ? e : new Error(String(e)), null),
    );
    return;
  }
  if ($isBrowser) {
    queueMicrotask(() => done(null, null));
    return;
  }
  const buffer = Buffer.allocUnsafeSlow(CHUNK);
  const read = (wait) => {
    fs.read(0, buffer, 0, CHUNK, null, (e, n) => {
      if (e === null || e === undefined) done(null, n === 0 ? null : buffer.subarray(0, n));
      else if (e.code === "EAGAIN") setTimeout(read, wait, Math.min(wait * 2, 50));
      else if (e.code === "EINTR") read(wait);
      else if (e.code === "EOF" || e.code === "EBADF") done(null, null);
      else done(e, null);
    });
  };
  read(1);
};

const toChunk = (step) => {
  if (step.done) return null;
  const bytes = toBytes(step.value);
  return bytes.length === 0 ? $nextChunk() : bytes;
};
const $nextChunk = async () => toChunk(await given.stdin.next());

/** What `run` was given as standard input, as an iterator, or null for the host's. */
export const $givenInput = () => given.stdin;

// Arguments, environment, program name

/** The program's arguments, as an array of strings (D-347). */
export const $args = () => {
  if (given.args !== null) return given.args;
  return $isBrowser ? [] : proc.argv.slice(2).map(toText);
};

/** The variable that names the program for `env::program_name`. */
const NAME = "CHEBY_PROGRAM_NAME";
let toldName = null;
if (!$isBrowser && proc.env[NAME] !== undefined) {
  // `cheby run` and `cheby test` set it (D-369, D-2274). Neither the program nor
  // its children see it.
  toldName = proc.env[NAME];
  delete proc.env[NAME];
}

/** The program's name: the package's, or the entry file's path (D-2274). */
export const $programName = () => {
  if ($isBrowser) return given.name;
  return toldName !== null ? toldName : toText(proc.argv[1] ?? given.name);
};

/**
 * The variable in which `cheby test` gives the directory for a run's scratch
 * directories, which it removes at the end (D-1067).
 */
const ROOT = "CHEBY_TEMP_ROOT";
let toldRoot = null;
if (!$isBrowser && proc.env[ROOT] !== undefined) {
  toldRoot = proc.env[ROOT];
  delete proc.env[ROOT];
}

/** Where scratch directories go: the host's temporary directory, as native finds it. */
export const $tempRoot = () => {
  if (toldRoot !== null) return toldRoot;
  return proc.platform === "win32" ? $builtin("os").tmpdir() : (proc.env.TMPDIR ?? "/tmp");
};

/** The environment as an object, for a child to inherit. */
export const $environment = () => (given.env !== null ? given.env : $isBrowser ? {} : proc.env);

/** The environment variable `name`, or undefined. */
export const $variable = (name) => {
  if (name === "" || name.includes("=") || name.includes("\0")) return undefined;
  const all = $environment();
  if (!Object.hasOwn(all, name)) return undefined;
  const value = all[name];
  return value === undefined ? undefined : toText(value);
};

/** The number of cores the program may use, at least 1 (D-657). */
export const $cores = () => {
  if ($isBrowser) return Math.max(1, globalThis.navigator?.hardwareConcurrency ?? 1);
  return Math.max(1, $builtin("os").availableParallelism());
};
