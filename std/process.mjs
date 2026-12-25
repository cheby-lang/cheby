// The kernels of std::process, over the child processes of Node and Bun
// (D-1907 to D-1919). A browser has none (D-2274).

import {
  $builtin,
  $environment,
  $exit,
  $flushBeforeRead,
  $givenInput,
  $isBrowser,
  $tempRoot,
  $writeBytes,
  $writesToHost,
} from "../runtime-js/host.mjs";
import { $bytes, $u8 } from "../runtime-js/bytes.mjs";
import {
  BROKEN_PIPE,
  closed,
  failure,
  invalidInput,
  NOT_FOUND,
  otherFailure,
  PERMISSION_DENIED,
  streamFailure,
  unsupported,
} from "../runtime-js/ioerror.mjs";
import { $listArray } from "../runtime-js/list.mjs";
import { $drop, $f, $Handle, $ok, $room, $T2, $world } from "../runtime-js/rt.mjs";
import { checkCancel, checkMade, current, decide, hold, park, wake } from "../runtime-js/sched.mjs";
import { shareInput } from "../runtime-js/stdin.mjs";
import { Alive, done, Opened, StreamInput, StreamOutput, Waiters } from "../runtime-js/stream.mjs";

const fs = $builtin("fs");
const net = $builtin("net");

/** Children on Windows start by its own rules (D-3152). */
const isWindows = !$isBrowser && $builtin("os").platform() === "win32";

/** Ends the program as a termination does (D-709, D-1022), or fails a case (D-2056). */
export const sys_exit = (status) =>
  $world.current === null ? $exit(status) : $world.current.exit(status);

/** The name of an operation in a report: the public function that called it. */
const named = (caller, own) =>
  caller === 1
    ? "process::run"
    : caller === 2
      ? "process::output"
      : caller === 3
        ? "process::with_child"
        : own;

/** Names a scope in the report of a case of a property, and nothing outside one. */
export const sys_name_scope = (caller) => {
  $world.current?.nameScope(named(caller, "process::run"), null, false);
};

// Handles

const opened = new Opened();

/** `Err` for the error `e` of a pipe. The host's pipes are sockets. */
const pipeFailure = (e) =>
  // Windows calls a pipe whose reader is gone the end of the file.
  e.code === "EPIPE" || e.code === "ECONNRESET" || e.code === "EOF"
    ? failure(BROKEN_PIPE)
    : otherFailure(e);

/** What the child wrote to the file `fd`, whose offset it left at the end. */
const contents = (fd) => {
  const data = new Uint8Array(fs.fstatSync(fd).size);
  let at = 0;
  while (at < data.length) {
    const n = fs.readSync(fd, data, at, data.length - at, at);
    if (n === 0) break;
    at += n;
  }
  return data.subarray(0, at);
};

/** One end of a pipe that the program did not ask for. */
const unpiped = () => ({
  closed: null,
  read() {
    return this.closed ?? invalidInput;
  },
  write() {
    return this.closed ?? invalidInput;
  },
  close(result) {
    this.closed = result;
  },
});

const reading = (stream) =>
  stream === null ? unpiped() : new StreamInput(stream, new Alive(stream), pipeFailure, true);

/** The handle `process::Child`. */
export class Child extends $Handle {
  constructor(process, stdout, captured) {
    super();
    /** The host's child process. */
    this.process = process;
    /** Temporary files with what it wrote to the program's own output. */
    this.captured = captured;
    /** Its standard output, with standard error when they are one, or null. */
    this.stdout = stdout;
    const { stdin } = process;
    this.input =
      stdin === null ? unpiped() : new StreamOutput(stdin, new Alive(stdin), pipeFailure);
    this.outputs = [reading(stdout), reading(process.stderr)];
    const alive = new Alive(process);
    this.waiters = new Waiters(alive);
    /** The runner that waits for its end. */
    this.ending = new Waiters(alive);
    /** How it ended, as `Ok((0, code))` or `Ok((1, signal))`, or null. */
    this.status = null;
    /** Whether its runner is done with it. */
    this.finished = false;
    /** The error of the last signal. */
    this.refused = null;
    process.on("error", (e) => {
      this.refused = e;
    });
    process.on("exit", (code, signal) => this.exited(code, signal));
    opened.add(this);
  }

  exited(code, signal) {
    opened.delete(this);
    this.join();
    const number = signal === null ? 0 : $builtin("os").constants.signals[signal];
    this.status = $ok(signal === null ? new $T2(0, code) : new $T2(1, number));
    this.waiters.wakeAll(this.status);
    this.ending.wakeAll(undefined);
  }

  /** Adds what the child wrote to the program's own output to that. */
  join() {
    // The host calls this outside the case of a property that made the child.
    const isDropped = this.made !== null && this.made.isSilent;
    for (const { fd, stream } of this.captured) {
      if (!isDropped) $writeBytes(stream, contents(fd));
      fs.closeSync(fd);
    }
    this.captured = [];
  }

  /** Closes the program's ends of its pipes. */
  closePipes() {
    const { stdin } = this.process;
    for (const stream of [stdin, this.stdout, this.process.stderr]) stream?.destroy();
  }

  /** Sends `signal`, and returns `Ok(Nil)` or the `Err` of the system. */
  signal(signal) {
    // One that ended takes a signal as long as its runner knows it.
    if (this.status !== null) return done;
    this.refused = null;
    this.process.kill(signal);
    return this.refused === null ? done : streamFailure(this.refused);
  }

  /** Ends it with the program, without waiting. Later output is another run's. */
  stop() {
    this.signal("SIGKILL");
    this.join();
  }

  // Its output still joins the program's, at its end or at the program's.
  $free() {
    this.signal("SIGKILL");
  }
}
Child.prototype.$name = "Child";

/** The children that a case of a property started (D-2051). */
class CaseChildren {
  constructor() {
    this.all = [];
  }

  /** Ends those that still run and waits for them. The result is `then`'s, or `$P`. */
  end(then) {
    this.all = this.all.filter((child) => child.status === null && child.signal("SIGKILL") === done);
    return this.wait(then);
  }

  wait(then) {
    const child = this.all.find(({ status }) => status === null);
    if (child === undefined) return then();
    const w = hold("process::finish");
    w.finish = () => this.wait(then);
    return child.ending.park(w, null, w.op);
  }
}

/** The handles `process::Reader` and `process::Writer`: an end of a child's pipe. */
export class Reader extends $Handle {
  constructor(pipe) {
    super();
    this.pipe = pipe;
  }
}
Reader.prototype.$name = "Reader";

export class Writer extends $Handle {
  constructor(pipe) {
    super();
    this.pipe = pipe;
  }
}
Writer.prototype.$name = "Writer";

// Starting

const INHERITED = 0;
const DISCARDED = 1;
const PIPED = 2;
const TO_FILE = 3;
const AS_STDOUT = 4;

/**
 * Starts a child. Each stream has a code, and a file for the code 3. The
 * checks and their order are native's.
 */
export const sys_start = (
  program,
  args,
  dir,
  clearEnv,
  env,
  inCode,
  inFile,
  outCode,
  outFile,
  errCode,
  errFile,
  caller,
) =>
  decide(named(caller, "process::start"), null, () =>
    start(
      program,
      args,
      dir,
      clearEnv,
      env,
      [
        [inCode, inFile],
        [outCode, outFile],
        [errCode, errFile],
      ],
      caller,
    ),
  );

const start = (program, args, dir, clearEnv, env, streams, caller) => {
  if ($isBrowser) return unsupported;
  const [, [outCode], [errCode]] = streams;
  for (const [i, [code, file]] of streams.entries()) {
    if (code === TO_FILE ? file.t === 1 : code > AS_STDOUT || (code === AS_STDOUT && i < 2)) {
      return invalidInput;
    }
  }
  const edits = $listArray(env).map(({ f0: name, f1: value }) => [
    name,
    value.t === 0 ? value.f0 : undefined,
  ]);
  const given = [...$listArray(args)];
  const texts = [program, ...given, ...edits.flat()];
  if (dir.t === 0) texts.push(dir.f0);
  const isWrong =
    program === "" ||
    texts.some((text) => text !== undefined && text.includes("\0")) ||
    edits.some(([name]) => name === "" || name.includes("="));
  if (isWrong) return invalidInput;
  for (const [code, file] of streams) {
    if (code !== TO_FILE) continue;
    checkMade(file.f0);
    if (file.f0.closed) return closed;
  }
  checkCancel();
  $flushBeforeRead();
  $room();

  const variables = clearEnv ? {} : { ...$environment() };
  for (const [name, value] of edits) {
    const known = nameIn(variables, name);
    if (value === undefined) delete variables[known];
    else variables[known] = value;
  }
  if (isWindows && clearEnv && !edits.some(([name]) => isRoot(name))) {
    // Windows's own libraries fail to load without it.
    const root = $environment().SystemRoot;
    if (root !== undefined) variables.SystemRoot = root;
  }
  const path = isWindows ? resolveOnWindows(program, variables) : resolve(program, variables);
  if (typeof path !== "string") return path;
  if (isWindows && dir.t === 0) {
    // The host says of every directory that will not do that the program is missing.
    const found = fs.statSync(dir.f0, { throwIfNoEntry: false });
    if (found === undefined) return failure(NOT_FOUND);
    if (!found.isDirectory()) return streamFailure({ code: "ENOTDIR" });
  }

  const captured = [];
  const stdio = [];
  for (const [i, [code, file]] of streams.entries()) {
    const place = placeOf(code, code === TO_FILE ? file.f0 : null, i, captured);
    if (typeof place === "object") {
      for (const { fd } of captured) fs.closeSync(fd);
      return place;
    }
    stdio.push(place);
  }
  if (errCode === AS_STDOUT) stdio[2] = stdio[1];

  // The host starts the child at once, except when a connection for two of
  // its streams is made first.
  let result = null;
  let w = null;
  const { current: world } = $world;
  const tell = (outcome) => {
    result = outcome;
    if (world !== null && outcome.t === 0) {
      outcome.f0.made = world;
      (world.children ??= new CaseChildren()).all.push(outcome.f0);
    }
    // A start that was cancelled meanwhile leaves no child.
    if (w !== null && !wake(w, outcome)) $drop(outcome);
  };
  const options = { argv0: program, env: variables, stdio, windowsHide: true };
  if (dir.t === 0) options.cwd = dir.f0;
  if (errCode === AS_STDOUT && outCode === PIPED) {
    (isWindows ? connectedOnWindows : connected)((e, ours, theirs) => {
      if (e !== null) {
        tell(streamFailure(e));
        return;
      }
      stdio[1] = stdio[2] = theirs;
      launch(path, given, options, captured, ours, tell);
      if (isWindows) fs.closeSync(theirs);
      else theirs.destroy();
    });
  } else {
    launch(path, given, options, captured, null, tell);
  }
  if (result !== null) return result;
  w = current();
  return park(null, named(caller, "process::start"));
};

/**
 * Starts `path` and calls `tell` with the `Child` or the `Err`, at once or
 * in a later task. `merged` is the stream of both outputs, or null.
 */
const launch = (path, args, options, captured, merged, tell) => {
  const fail = (e) => {
    for (const { fd } of captured) fs.closeSync(fd);
    merged?.destroy();
    tell(streamFailure(e));
  };
  let process;
  try {
    process = isWindows
      ? spawnOnWindows(path, args, options)
      : $builtin("child_process").spawn(path, args, options);
  } catch (e) {
    if (e.code === undefined) throw e;
    // A script without `#!`, which the shell runs. Node's own start knows it.
    if (e.code === "ENOEXEC") {
      launch("/bin/sh", [path, ...args], { ...options, argv0: "sh" }, captured, merged, tell);
    } else fail(e);
    return;
  }
  if (process.pid === undefined) process.once("error", fail);
  else tell($f($ok(new Child(process, merged ?? process.stdout, captured))));
};

/**
 * The name under which `variables` holds the variable `name`: Windows
 * matches names without regard to case.
 */
const nameIn = (variables, name) =>
  isWindows
    ? (Object.keys(variables).find((known) => known.toUpperCase() === name.toUpperCase()) ?? name)
    : name;

const isRoot = (name) => name.toUpperCase() === "SYSTEMROOT";

/**
 * `resolve` on Windows: `PATH` holds `;`, a name may lack its `.com` or
 * `.exe`, and no file has a permission to be run.
 */
const resolveOnWindows = (program, variables) => {
  const { resolve: join, extname, delimiter } = $builtin("path");
  const at = (path) =>
    (extname(path) === "" ? [] : [path])
      .concat(path + ".com", path + ".exe")
      .find((file) => fs.statSync(file, { throwIfNoEntry: false })?.isFile());
  if (/[/\\:]/.test(program)) return at(join(program)) ?? failure(NOT_FOUND);
  const root = $environment().SystemRoot ?? "C:\\Windows";
  const places = variables[nameIn(variables, "PATH")] ?? join(root, "System32") + delimiter + root;
  for (const place of places.split(delimiter)) {
    // A directory with a `;` in its name stands in quotes.
    const dir = place.replaceAll('"', "");
    const path = dir === "" ? undefined : at(join(dir, program));
    if (path !== undefined) return path;
  }
  return failure(NOT_FOUND);
};

/**
 * `text` in quotes for one line of arguments, by the rules of Microsoft's C
 * runtime: a backslash is itself, but before a quote, or the closing one, it
 * is written twice.
 */
const quoted = (text) =>
  '"' + text.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, "$1$1") + '"';

/** An argument that every program takes as it is without quotes. */
const PLAIN = /^[^\s"*?[\]{}'~@`]+$/;

/**
 * `text` for `cmd.exe`, as native's: in quotes unless every character is
 * harmless, a quote written twice, and no `%` that starts a variable.
 */
const quotedForBatch = (text) => {
  if (/^[\w#$*+\-./:?@\\]+$/.test(text) && !text.endsWith("\\")) return text;
  const inner = text
    .replace(/(\\*)"/g, '$1$1""')
    .replace(/(\\+)$/, "$1$1")
    .replaceAll("%", "%%cd:~,%");
  return '"' + inner + '"';
};

/**
 * Starts `path` on Windows, which gives a program one line of arguments.
 * The host would leave marks such as `*` outside quotes, where many programs
 * expand them, and starts no batch file by itself.
 */
const spawnOnWindows = (path, args, options) => {
  const { spawn } = $builtin("child_process");
  const own = { ...options, windowsVerbatimArguments: true };
  if (/\.(bat|cmd)$/i.test(path)) {
    if (args.some((arg) => /[\r\n]/.test(arg))) {
      throw Object.assign(new Error("batch file arguments are invalid"), { code: "EINVAL" });
    }
    const line = [quoted(path), ...args.map(quotedForBatch)].join(" ");
    const { ComSpec } = $environment();
    return spawn(ComSpec ?? "cmd.exe", ["/e:ON", "/v:OFF", "/d", "/c", '"' + line + '"'], {
      ...own,
      argv0: "cmd.exe",
    });
  }
  const line = args.map((arg) => (PLAIN.test(arg) ? arg : quoted(arg)));
  return spawn(path, line, { ...own, argv0: quoted(options.argv0) });
};

/** The path of `program` for the environment `variables`, or an `Err`. */
const resolve = (program, variables) => {
  if (program.startsWith("/")) return program;
  // The child may start in another directory, so a path must not depend on it.
  const join = $builtin("path").resolve;
  if (program.includes("/")) return join(program);
  let denied = false;
  for (const dir of (variables.PATH ?? "/usr/bin:/bin").split(":")) {
    const path = join(dir, program);
    try {
      if (!fs.statSync(path).isFile()) continue;
      denied = true;
      fs.accessSync(path, fs.constants.X_OK);
      return path;
    } catch (e) {
      if (e.code === undefined) throw e;
      // Not there, or not to be run. The next directory may have it.
    }
  }
  return failure(denied ? PERMISSION_DENIED : NOT_FOUND);
};

/**
 * Where the child's stream `i` goes, in the host's form: a word, or a
 * descriptor. It is an `Err` when `file` cannot be used there (D-1924).
 */
const placeOf = (code, file, i, captured) => {
  if (code === INHERITED) return inherited(i, captured);
  if (code === DISCARDED) return "ignore";
  if (code !== TO_FILE) return "pipe";
  if (file.std) return (file.fd === 0) === (i === 0) ? inherited(file.fd, captured) : invalidInput;
  if ((file.input !== null) !== (i === 0)) return invalidInput;
  return i > 0 || file.input.share() ? file.fd : invalidInput;
};

/**
 * The program's own stream `fd`, for a child. When what the program writes
 * goes to a function, as under `cheby test`, the child writes to a file that
 * is read when it ended (D-1918).
 */
const inherited = (fd, captured) => {
  if (fd === 0) {
    if ($givenInput() !== null) return "ignore";
    shareInput();
    return 0;
  }
  if ($writesToHost(fd)) return fd;
  const known = captured.find(({ stream }) => stream === fd);
  if (known !== undefined) return known.fd;
  const path = temporary("output");
  const file = fs.openSync(path, "wx+", 0o600);
  fs.unlinkSync(path);
  captured.push({ stream: fd, fd: file });
  return file;
};

/** A new path in the directory `root`. */
const temporary = (what, root = $tempRoot()) => {
  const [a, b] = globalThis.crypto.getRandomValues(new Uint32Array(2));
  return $builtin("path").join(root, "cheby-" + what + "-" + a.toString(16) + b.toString(16));
};

/** The most bytes of a socket's path on every system: macOS takes 103, and Linux 107. */
const SOCKET_PATH = 103;

/** A new path for a socket. A path in a temporary directory with a long name may be too long. */
const socketPath = () => {
  const path = temporary("pipe");
  return globalThis.Buffer.byteLength(path) <= SOCKET_PATH ? path : temporary("pipe", "/tmp");
};

/**
 * Makes a connection between two sockets and calls `tell(error, ours, theirs)`.
 * The host gives a child one pipe per stream, and only a socket can be two
 * of its streams, which keeps the order of what it writes to them.
 */
const connected = (tell) => {
  let ours = null;
  let theirs = null;
  const server = net.createServer({ pauseOnConnect: true, allowHalfOpen: true }, (socket) => {
    ours = socket;
    server.close();
    ready();
  });
  const ready = () => {
    if (ours !== null && theirs !== null) tell(null, ours, theirs);
  };
  const fail = (e) => {
    server.close();
    tell(e, null, null);
  };
  const path = socketPath();
  server.once("error", fail);
  server.listen(path, () => {
    const socket = net.connect(path);
    socket.once("error", fail);
    socket.once("connect", () => {
      socket.off("error", fail);
      theirs = socket;
      ready();
    });
  });
};

/**
 * `connected` on Windows: `theirs` is a descriptor of a named pipe's other
 * end, whose reads and writes wait as a program expects of its streams.
 */
const connectedOnWindows = (tell) => {
  const path = "\\\\.\\pipe\\" + $builtin("path").basename(temporary("pipe"));
  let theirs = null;
  const server = net.createServer({ pauseOnConnect: true, allowHalfOpen: true }, (socket) => {
    server.close();
    tell(null, socket, theirs);
  });
  server.once("error", (e) => {
    server.close();
    tell(e, null, null);
  });
  server.listen(path, () => {
    try {
      theirs = fs.openSync(path, "r+");
    } catch (e) {
      server.close();
      tell(e, null, null);
    }
  });
};

// A child

export const sys_wait = (child, caller) =>
  decide(named(caller, "process::wait"), child, () => waitFor(child, caller));
const waitFor = (child, caller) => {
  checkCancel();
  $room();
  if (child.finished) return closed;
  if (child.status !== null) return child.status;
  return child.waiters.park(current(), null, named(caller, "process::wait"));
};

const SIGNALS = ["SIGINT", "SIGTERM", "SIGKILL"];

export const sys_signal = (child, which) => {
  checkMade(child);
  const signal = SIGNALS[which];
  if (signal === undefined) return invalidInput;
  if (child.finished) return closed;
  $room();
  return child.signal(signal);
};

/** Ends a child after its runner's body: kills it if it runs, and waits for it. */
export const sys_finish = (child, caller) =>
  $world.current === null
    ? finish(child, caller)
    : $world.current.decideAlways(named(caller, "process::finish"), child, () =>
        finish(child, caller),
      );
const finish = (child, caller) => {
  if (child.finished) return undefined;
  $room();
  child.finished = true;
  child.input.close(closed);
  for (const output of child.outputs) output.close(closed);
  child.waiters.wakeAll(closed);
  child.closePipes();
  // One that may not be killed is left to itself (D-1928).
  if (child.status !== null || child.signal("SIGKILL") !== done) return undefined;
  return child.ending.park(current(), null, named(caller, "process::finish"));
};

// Pipes

export const sys_stdin = (child) => {
  checkMade(child);
  return new Writer(child.input);
};

export const sys_output = (child, which) => {
  checkMade(child);
  return new Reader(child.outputs[which - 1]);
};

const takeLine = (buffer) => buffer.line();
const takeAll = (buffer) => {
  const all = buffer.all();
  return all instanceof Uint8Array ? $ok($bytes(all)) : all;
};

const read = (reader, take, op) => decide(op, reader, () => reader.pipe.read(take, op));

export const sys_read_bytes = (reader, limit) =>
  read(reader, (buffer) => buffer.bytes(limit), "process::read_bytes");

export const sys_read_line = (reader) => read(reader, takeLine, "process::read_line");

export const sys_read_all = (reader, caller) =>
  read(reader, takeAll, named(caller, "process::read_all"));

const write = (writer, data, op) => decide(op, writer, () => writer.pipe.write(data, op));

export const sys_write_bytes = (writer, data, caller) =>
  write(writer, $u8(data), named(caller, "process::write_bytes"));

const encoder = new TextEncoder();

export const sys_write = (writer, text) => write(writer, encoder.encode(text), "process::write");

/** Closes a child's standard input now. Fibers that wait to write are told so. */
export const sys_close = (writer) => {
  checkMade(writer);
  const { pipe } = writer;
  if (pipe.closed !== null) return pipe.closed;
  if (pipe.stream === undefined) return invalidInput;
  $room();
  pipe.close(closed);
  pipe.stream.destroy();
  return done;
};
