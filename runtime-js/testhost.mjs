// A host process of `cheby test --target js` (D-2262): it runs tests one at a
// time, each as a root fiber, and tells the parent `cheby` what happens
// (crates/cheby_driver/src/js/test.rs). What the two say to each other is
// private to them.
//
// The command line names a job file and, after a host that ended early, the
// test to go on with. The job holds what each test's session gives its
// properties (std/property.mjs) and the modules, as the index of their first
// test and of the one after their last. A host takes a module by making a file
// that no other host has made, so the parent need not say anything, and
// standard input stays the tests' (§13.6).
//
// The host writes to standard output, at once and in one write for each
// message: the job's marker, then JSON, then a line ending. Output that foreign
// code writes past the runtime has no marker, and the parent takes it as the
// running test's. The messages are:
//
//     { begin: i }               the test i starts
//     { stdout: s }              it wrote the text s
//     { stdoutBytes: s }         it wrote bytes, each a character of s
//     { stderr: s }, { stderrBytes: s }
//     { end: i, failure, session }   it ended: null or the text of its failure
//                                block, and what its properties recorded
//     { refused: s }             this host cannot run tests

import { $builtin, $capture, $writeErr, $writeOut } from "./host.mjs";
import { prepare } from "./program.mjs";
import { $fatalReport, $panicReport } from "./report.mjs";
import { startRun } from "./sched.mjs";

const fs = $builtin("fs");
const { process } = globalThis;

/** Runs the tests of a build, pairs of an id and a function value. */
export const serve = async (tests) => {
  const [, , file, from] = process.argv;
  const job = JSON.parse(fs.readFileSync(file, "utf8"));
  const send = (message) => writeAll(`${job.marker}${JSON.stringify(message)}\n`);
  const wrong = prepare({ args: [] }, job.name);
  if (wrong !== null) {
    send({ refused: wrong });
    process.exit(1);
  }
  watch(job.watch, job.parent);
  captureConsole();
  const alone = resources();
  const run = async (first, last) => {
    for (let i = first; i < last; i++) {
      await runTest(tests[i][1], i, job.sessions[i], send);
      // A listener that a test left would hide the deadlock of a later one.
      if (await leavesMoreThan(alone)) process.exit(0);
    }
  };
  if (from !== undefined) {
    const first = Number(from);
    await run(first, job.modules.find((module) => first < module[1])[1]);
  }
  for (const [i, [first, last]] of job.modules.entries()) {
    if (take(`${job.claims}/${i}`)) await run(first, last);
  }
  process.exit(0);
};

/** Ends this host when the process `parent` is gone: `file` is testwatch.mjs. */
const watch = (file, parent) => {
  const { Worker } = $builtin("worker_threads");
  const worker = new Worker(file, { workerData: parent });
  worker.on("message", () => process.exit(1));
  // The watch must not keep a host alive: that would hide a deadlock.
  worker.unref();
};

/** Makes the file `path`, and says whether no other host had made it. */
const take = (path) => {
  try {
    fs.closeSync(fs.openSync(path, "wx"));
    return true;
  } catch (e) {
    if (e.code === "EEXIST") return false;
    throw e;
  }
};

const runTest = async (test, i, session, send) => {
  send({ begin: i });
  const sink = (text, bytes) => (data) =>
    send(
      typeof data === "string"
        ? { [text]: data }
        : { [bytes]: globalThis.Buffer.from(data).toString("latin1") },
    );
  const restore = $capture(sink("stdout", "stdoutBytes"), sink("stderr", "stderrBytes"), true);
  const outcome = await startRun(test, true, session);
  restore();
  const { started, verdicts, recorded } = session;
  send({ end: i, failure: failureOf(outcome), session: { started, verdicts, recorded } });
  // The runtime's state is not to be trusted any more.
  if (outcome.kind === "broken") process.exit(1);
};

/** The text of the failure block of a test that ended so, or null (§13.6). */
const failureOf = (outcome) => {
  switch (outcome.kind) {
    case "value":
      return outcome.value === undefined ? null : `${outcome.value}\n`;
    case "exit":
      return `process::exit called with status ${outcome.status}\n`;
    case "cancelled":
      return outcome.report;
    case "panic": {
      const report = $panicReport(outcome.panic);
      // A property's report stands without the place of the panic (D-1825).
      return outcome.panic.isProperty === true ? report.slice(report.indexOf("\n") + 1) : report;
    }
    default: {
      const { error } = outcome;
      return $fatalReport(error instanceof Error ? String(error.stack ?? error) : String(error));
    }
  }
};

/** Writes all of `text` to the parent. Without a parent there is nothing to do. */
const writeAll = (text) => {
  let rest = globalThis.Buffer.from(text);
  while (rest.length > 0) {
    try {
      rest = rest.subarray(fs.writeSync(1, rest));
    } catch (e) {
      if (e.code === "EAGAIN") Atomics.wait(still, 0, 0, 1);
      else if (e.code !== "EINTR") process.exit(1);
    }
  }
};
const still = new Int32Array(new SharedArrayBuffer(4));

/** Gives what foreign code logs to the test that runs. */
const captureConsole = () => {
  const { Console } = $builtin("console");
  const { Writable } = $builtin("stream");
  const stream = (write) =>
    new Writable({
      decodeStrings: false,
      write(chunk, _, done) {
        write(String(chunk));
        done();
      },
    });
  globalThis.console = new Console({ stdout: stream($writeOut), stderr: stream($writeErr) });
};

// What keeps the host alive

const resources = () => process.getActiveResourcesInfo?.() ?? [];

/**
 * Whether more keeps the host alive than `alone`. What a test closed goes in
 * one of the next turns of the event loop.
 */
const leavesMoreThan = async (alone) => {
  for (let turn = 0; turn < 8; turn++) {
    if (resources().length <= alone.length) return false;
    await new Promise((resolve) => setImmediate(resolve));
  }
  return resources().length > alone.length;
};
