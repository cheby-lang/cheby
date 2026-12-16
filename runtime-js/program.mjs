// The start and the end of a program: what the generated `program.mjs` and
// `main.mjs` call (D-2254).
//
//     // program.mjs
//     export const run = (options) => start(main, options, "geo");
//     // main.mjs
//     run().then(finish);

import { $config } from "./rt.mjs";
import {
  $configure,
  $endProcess,
  $endStreams,
  $flushOut,
  $unfit,
  $variable,
  $writeErr,
} from "./host.mjs";
import { $fatalReport, $panicReport } from "./report.mjs";
import { startRun } from "./sched.mjs";

/** The exit statuses of §10.10 and §11.6, those of a native program. */
const SUCCESS = 0;
const FAILURE = 1;
const PANIC = 101;
const DEADLOCK = 103;
/** What a native program that aborts has in a shell. */
const BROKEN = 134;

let isRunning = false;

/**
 * Runs the program whose `main` is the function value `main`, in the package
 * `name`, and gives a `Promise` of its exit status. `main` returns undefined, or
 * the status when it has printed an `Err`.
 *
 * Every field of `options` may be left out, and the host's own is used then:
 *
 * - `stdout`, `stderr`: a function that takes text. Standard output comes in
 *   finished lines, or what is there when the program flushes it.
 * - `stdin`: a string, bytes, or an iterable of strings and bytes, which may
 *   be asynchronous, such as a `ReadableStream`.
 * - `args`: an array of strings.
 * - `env`: an object of strings.
 *
 * The program never ends the host's process. One run follows the other: a
 * call while one is under way is rejected.
 */
export const start = async (main, options, name) => {
  const chosen = checked(options);
  if (isRunning) throw new Error("the program is already running");
  const wrong = prepare(chosen, name);
  if (wrong !== null) {
    const say = chosen.stderr ?? ((text) => console.error(text.trimEnd()));
    say(`error: ${wrong}\n`);
    return FAILURE;
  }
  isRunning = true;
  try {
    const status = statusOf(await startRun(main));
    return $endStreams() !== null && status === SUCCESS ? FAILURE : status;
  } finally {
    isRunning = false;
  }
};

/**
 * Checks the host and sets what the program `name` sees of it. Returns what is
 * wrong, or null.
 */
export const prepare = (options, name) => {
  const lack = $unfit();
  if (lack !== null) return lack;
  $configure(options, name);
  return readBacktrace();
};

/** Ends the host's process with the status of `run`, for `main.mjs` (D-2272). */
export const finish = $endProcess;

/** Prints how the run ended, and gives its status. */
const statusOf = (outcome) => {
  switch (outcome.kind) {
    case "value":
      // The entry's status is an I64, as on native.
      return outcome.value === undefined ? SUCCESS : Number(outcome.value);
    case "exit":
      return outcome.status;
    case "panic":
      return told($panicReport(outcome.panic), PANIC);
    case "deadlock":
      return told(outcome.report, DEADLOCK);
    default:
      return told($fatalReport(describe(outcome.error)), BROKEN);
  }
};

/** Writes `text` after what standard output still holds. */
const told = (text, status) => {
  $flushOut();
  $writeErr(text);
  return status;
};

/** An unexpected error with the host's stack, which a bug report needs. */
const describe = (e) => {
  if (!(e instanceof Error)) return String(e);
  const stack = typeof e.stack === "string" ? e.stack.trimEnd() : "";
  return stack.includes(e.message) ? stack : `${e.name}: ${e.message}\n${stack}`.trimEnd();
};

/** Reads `CHEBY_BACKTRACE` (D-1038, D-2280). Returns what is wrong, or null. */
const readBacktrace = () => {
  const value = $variable("CHEBY_BACKTRACE") ?? "";
  if (value !== "" && value !== "0" && value !== "1") {
    return `CHEBY_BACKTRACE must be 0 or 1, not "${value}"`;
  }
  $config.backtrace = value === "1";
  // V8 and JavaScriptCore keep 10 frames unless they are told.
  if ($config.backtrace && Error.stackTraceLimit < FRAMES) Error.stackTraceLimit = FRAMES;
  return null;
};
const FRAMES = 100;

const checked = (options) => {
  const given = options === undefined || options === null ? {} : options;
  const { stdout, stderr, stdin, args, env } = given;
  const must = (holds, field, what) => {
    if (!holds) throw new TypeError(`run: ${field} must be ${what}`);
  };
  const isText = (x) => typeof x === "string";
  must(stdout === undefined || typeof stdout === "function", "stdout", "a function");
  must(stderr === undefined || typeof stderr === "function", "stderr", "a function");
  must(
    stdin === undefined || isText(stdin) || (typeof stdin === "object" && stdin !== null),
    "stdin",
    "a string, bytes or an iterable of them",
  );
  must(
    args === undefined || (Array.isArray(args) && args.every(isText)),
    "args",
    "an array of strings",
  );
  must(env === undefined || (typeof env === "object" && env !== null), "env", "an object");
  return { stdout, stderr, stdin, args, env };
};
