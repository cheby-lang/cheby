// Runs the tests of a build on a host that has no test process of its own,
// such as a browser page (D-2457). The bundle that `cheby` builds for it
// exports `run(options)`, which calls `$runTests` with every test in order:
// its id, its function value and its session, which `std/property.mjs` reads.
//
// `options` takes the fields of a program's `run` (D-2254) and these:
//
// - `onBegin(i)`: called as the test i starts.
// - `onOutput(i, text, isError)`: what the test i writes. Without it, the
//   output goes to `stdout` and `stderr`.
// - `onEnd(i, failure)`: called as the test i ends, with null when it passed
//   and otherwise the text of its failure block (§13.6).
//
// It gives a `Promise` of an array of what `onEnd` got, one per test. A test
// whose end leaves the runtime broken ends the run: the tests after it get
// the failure "not run".

import { $capture } from "./host.mjs";
import { prepare } from "./program.mjs";
import { $fatalReport, $panicReport } from "./report.mjs";
import { startRun } from "./sched.mjs";

let isRunning = false;

export const $runTests = async (tests, options = {}) => {
  if (isRunning) throw new Error("the tests are already running");
  const { onBegin, onOutput, onEnd } = options;
  const wrong = prepare({ ...options, args: options.args ?? [] }, options.name ?? "tests");
  if (wrong !== null) throw new Error(wrong);
  isRunning = true;
  const results = [];
  try {
    let broken = false;
    for (const [i, [, test, session]] of tests.entries()) {
      if (broken) {
        results.push("not run: an earlier test left the runtime broken\n");
        onEnd?.(i, results[i]);
        continue;
      }
      onBegin?.(i);
      const write = (isError) =>
        onOutput === undefined
          ? (isError ? options.stderr : options.stdout) ?? (() => {})
          : (text) => onOutput(i, String(text), isError);
      const restore = $capture(write(false), write(true));
      // A session is mutable: the properties record what they ran in it.
      const outcome = await startRun(test, true, { ...session });
      restore();
      broken = outcome.kind === "broken";
      results.push(failureOf(outcome));
      onEnd?.(i, results[i]);
    }
  } finally {
    isRunning = false;
  }
  return results;
};

/** The text of the failure block of a test that ended so, or null (§13.6). */
const failureOf = (outcome) => {
  switch (outcome.kind) {
    case "value":
      return outcome.value === undefined ? null : `${outcome.value}\n`;
    case "exit":
      return `process::exit called with status ${outcome.status}\n`;
    case "cancelled":
    case "deadlock":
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
