import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { $exit, $flushBeforeRead, $print, $eprint, $readInput } from "../host.mjs";
import { start } from "../program.mjs";
import { current, park, sleep, spawnDetached, wake } from "../sched.mjs";
import * as fiber from "../../std/fiber.mjs";
import { fn, wait } from "./fibers.mjs";

const PROGRAMS = fileURLToPath(new URL("./programs.mjs", import.meta.url));
const BROWSER = fileURLToPath(new URL("./browser.mjs", import.meta.url));

/** Runs a program to its end. `also` gets the child once it has started. */
const run = (name, { args = [], env = {}, also = () => {} } = {}) =>
  new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [PROGRAMS, name, ...args], {
      env: { ...process.env, ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const out = { stdout: "", stderr: "" };
    child.stdout.setEncoding("utf8").on("data", (text) => (out.stdout += text));
    child.stderr.setEncoding("utf8").on("data", (text) => (out.stderr += text));
    child.on("error", reject);
    child.on("close", (status, signal) => resolve({ ...out, status: status ?? signal }));
    also(child);
  });

test("the end of main ends the program", async () => {
  assert.deepEqual(await run("hello"), { stdout: "hello\nunfinished", stderr: "", status: 0 });
  assert.deepEqual(await run("err"), { stdout: "", stderr: "Error: no\n", status: 1 });
  assert.deepEqual(await run("finished"), { stdout: "done\n", stderr: "", status: 0 });
  assert.deepEqual(await run("listener"), { stdout: "over\n", stderr: "", status: 3 });
});

// @decisions: D-2308
test("a panic is reported as native reports it", async () => {
  assert.deepEqual(await run("panic"), {
    stdout: "before",
    stderr: "panicked at src/main.cheby:3:4:\nboom\n",
    status: 101,
  });
  assert.deepEqual(await run("overflow"), {
    stdout: "",
    stderr: "panicked at src/main.cheby:1:4:\nstack overflow\n",
    status: 101,
  });
  assert.deepEqual(await run("detached"), {
    stdout: "in a fibermain goes on\n",
    stderr: "panicked at src/main.cheby:9:9:\nlost\n",
    status: 0,
  });
});

test("CHEBY_BACKTRACE adds the host's stack, and is checked", async () => {
  const on = await run("overflow", { env: { CHEBY_BACKTRACE: "1" } });
  assert.match(
    on.stderr,
    /^panicked at src\/main\.cheby:1:4:\nstack overflow\nbacktrace:\n.*app\$count/s,
  );
  const wrong = await run("hello", { env: { CHEBY_BACKTRACE: "yes" } });
  assert.deepEqual(wrong, {
    stdout: "",
    stderr: 'error: CHEBY_BACKTRACE must be 0 or 1, not "yes"\n',
    status: 1,
  });
});

test("a deadlock is reported when the host is idle", async () => {
  assert.deepEqual(await run("deadlock"), {
    stdout: "so far",
    stderr: [
      "fatal error: all fibers are blocked",
      "  blocked in fiber::scope at src/a.cheby:1:1",
      "  blocked in fiber::join at src/a.cheby:9:2",
      "  blocked in time::sleep at src/a.cheby:9:12",
      "  blocked in channel::send at src/a.cheby:10:1",
      "  blocked in channel::receive at src/b.cheby:2:1",
      "  blocked in selector::select at <unknown location>",
      "",
    ].join("\n"),
    status: 103,
  });
  assert.deepEqual(await run("promise"), {
    stdout: "",
    stderr:
      "fatal error: all fibers are blocked\n  blocked in wait_for_it at src/main.cheby:2:2\n",
    status: 103,
  });
});

test("process::exit writes what is buffered and ends everything", async () => {
  assert.deepEqual(await run("exit"), { stdout: "last words", stderr: "", status: 7 });
  assert.deepEqual(await run("exit_high"), { stdout: "", stderr: "", status: 255 });
});

test("much output reaches a slow reader whole", async () => {
  for (const name of ["much", "much_without_blocking"]) {
    const { stdout, status } = await run(name, {
      also: (child) => {
        child.stdout.pause();
        setTimeout(() => child.stdout.resume(), 200);
      },
    });
    assert.equal(status, 0);
    assert.equal(stdout.length, 2_000_000 + 100_004);
    assert.ok(stdout.endsWith("é\nend"));
  }
});

test("a stream that is closed at the start takes everything", () => {
  const script = '"$0" "$1" much >&-; echo "$?" >&2';
  const { stderr } = spawnSync("sh", ["-c", script, process.execPath, PROGRAMS], {
    encoding: "utf8",
  });
  assert.equal(stderr, "0\n");
});

// @decisions: D-2274
test("a page gets its output by lines, and has no input, arguments or files", () => {
  const { stdout, stderr } = spawnSync(process.execPath, [BROWSER], { encoding: "utf8" });
  assert.equal(stderr, "");
  const calls = [
    ["log", "a"],
    ["log", ""],
    ["log", "bc"],
    ["error", "e"],
    null,
    [0, "geo", 1, 1, 15],
    true,
    ["log", "d"],
  ];
  assert.deepEqual(JSON.parse(stdout), ["browser", 4, calls]);
});

test("a reader that has gone ends the program with status 1, silently", async () => {
  const also = (child) => child.stdout.once("data", () => child.stdout.destroy());
  assert.deepEqual((await run("print_after_close", { also })).status, 1);
  assert.equal((await run("print_after_close", { also })).stderr, "");
  // `io::write_stdout` told the program, so its own status counts (D-574).
  assert.equal((await run("handled_close", { also })).status, 5);
});

// Windows has no signal that another process can send. The CLI's tests send a
// console event there.
const noSignals = { skip: process.platform === "win32" };

test("a signal cancels the scope that is armed, and then ends the program", noSignals, async () => {
  let asked = 0;
  const also = (child) => {
    child.stdout.on("data", () => {
      asked++;
      child.kill("SIGINT");
    });
  };
  const got = await run("interrupted", { also });
  assert.deepEqual(got, { stdout: "ready\n1 1\n", stderr: "", status: "SIGINT" });
  assert.equal(asked, 2);
});

test("a signal that no scope noticed takes its action after all", async () => {
  const { stdout, stderr, status } = await run("unnoticed");
  const ended = process.platform === "win32" ? 0xc000013a : "SIGTERM";
  assert.deepEqual([stdout, stderr, status], ["", "", ended]);
});

test("arguments, environment and name", async () => {
  const got = await run("environment", { args: ["a", "b c"], env: { CHEBY_TEST_A: "é" } });
  assert.deepEqual(JSON.parse(got.stdout), [["a", "b c"], "é", 1, 1, 1, 1, "programs.mjs", true]);
  const named = await run("environment", { env: { CHEBY_PROGRAM_NAME: "geo" } });
  assert.deepEqual(JSON.parse(named.stdout).slice(5, 7), [1, "geo"]);
});

// @decisions: D-2307
test("an error of the runtime is fatal and shows the host's stack", async () => {
  const got = await run("broken");
  assert.equal(got.status, 134);
  assert.match(got.stderr, /^fatal runtime error: TypeError: .*programs\.mjs/s);
});

// `run` inside another program

/** Reads standard input to its end. */
const readAll = function* () {
  let text = "";
  for (;;) {
    const me = current();
    $readInput((e, bytes) => wake(me, bytes));
    const bytes = yield* wait(park());
    if (bytes === null) return text;
    text += new TextDecoder().decode(bytes);
  }
};

// @decisions: D-2254, D-2295
test("run's options replace the host's streams", async () => {
  const out = [];
  const err = [];
  const options = {
    stdout: (text) => out.push(text),
    stderr: (text) => err.push(text),
    args: ["x"],
    env: { A: "1" },
  };
  const echo = fn(function* () {
    $print("prompt> ");
    $flushBeforeRead();
    $print("a\nb\nc" + (yield* readAll()));
    $eprint("e");
    return 2;
  });
  for (const stdin of [
    "in",
    new TextEncoder().encode("in"),
    ["i", "", new Uint8Array([110])],
    (async function* () {
      yield "i";
      yield "n";
    })(),
    new Blob(["in"]).stream(),
  ]) {
    out.length = err.length = 0;
    assert.equal(await start(echo, { ...options, stdin }, "geo"), 2);
    assert.deepEqual(out, ["prompt> ", "a\nb\n", "cin"]);
    assert.deepEqual(err, ["e"]);
  }
});

// @decisions: D-2295
test("run ends with each status and does not end the host", async () => {
  const err = [];
  const quiet = { stdout: () => {}, stderr: (text) => err.push(text) };
  const status = (g) => start(fn(g), quiet, "geo");
  assert.equal(await status(function* () {}), 0);
  assert.equal(
    await status(function* () {
      spawnDetached(fn(() => wait(sleep(1000, 0))));
      yield* wait(fiber.sys_yield_now());
      $exit(9);
    }),
    9,
  );
  assert.equal(
    await status(function* () {
      fiber.sys_raise("p", "q:1:1");
    }),
    101,
  );
  assert.deepEqual(err, ["panicked at q:1:1:\np\n"]);
  const full = {
    stdout: () => {
      throw new Error("full");
    },
  };
  const print = fn(function* () {
    $print("x");
  });
  assert.equal(await start(print, full, "geo"), 1);
});

// @decisions: D-2295
test("run refuses a second program at the same time, and wrong options", async () => {
  const slow = fn(function* () {
    yield* wait(sleep(0, 5_000_000));
    $print("first\n");
  });
  const out = [];
  const first = start(slow, { stdout: (text) => out.push(text) }, "geo");
  const other = { stdout: () => out.push("the refused run's") };
  await assert.rejects(start(slow, other, "geo"), /already running/);
  assert.equal(await first, 0);
  // The refused run changed nothing of the one that goes on.
  assert.deepEqual(out, ["first\n"]);
  assert.equal(await start(slow, { stdout: () => {} }, "geo"), 0);
  await assert.rejects(start(slow, { stdout: "x" }, "geo"), TypeError);
  await assert.rejects(start(slow, { args: "x" }, "geo"), TypeError);
});
