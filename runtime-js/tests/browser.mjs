// A page's view of the runtime, in a Node or Bun process without `process` and
// `setImmediate`. It prints what the tests of program.test.mjs compare.

const { process } = globalThis;
globalThis.process = undefined;
globalThis.setImmediate = undefined;

const calls = [];
const { log, error } = console;
console.log = (line) => calls.push(["log", line]);
console.error = (line) => calls.push(["error", line]);

const { $host, $print, $eprint, $writeOut, $readInput } = await import("../host.mjs");
const { start, finish } = await import("../program.mjs");
const { current, park, wake } = await import("../sched.mjs");
const env = await import("../../std/env.mjs");
const fiber = await import("../../std/fiber.mjs");
const { cpu_count } = await import("../../std/runtime.mjs");
const { fn, wait } = await import("./fibers.mjs");

const status = await start(
  fn(function* () {
    $print("a\n\nb");
    $writeOut("c\nd");
    $eprint("e\n");
    const me = current();
    $readInput((_, bytes) => wake(me, bytes));
    calls.push(yield* wait(park()));
    let done = false;
    setTimeout(() => {
      done = true;
    }, 10);
    while (!done) yield* wait(fiber.sys_yield_now());
    const dir = env.sys_current_dir();
    calls.push([env.args().n, env.program_name(), env.get("PATH").t, dir.t, dir.f0.f0]);
    calls.push(cpu_count() >= 1);
    return 4;
  }),
  undefined,
  "geo",
);
finish(status);
console.log = log;
console.error = error;
globalThis.process = process;
log(JSON.stringify([$host, status, calls]));
process.exit(0);
