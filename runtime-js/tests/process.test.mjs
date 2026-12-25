import assert from "node:assert/strict";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";

import { $bytes, $u8 } from "../bytes.mjs";
import { $drop } from "../rt.mjs";
import * as fiber from "../../std/fiber.mjs";
import * as file from "../../std/file.mjs";
import * as process from "../../std/process.mjs";
import * as time from "../../std/time.mjs";
import { start as startProgram } from "../program.mjs";
import { AS_STDOUT, ending, INHERIT, PIPE, sh, start, started } from "./children.mjs";
import { fn, value, wait } from "./fibers.mjs";

const isWindows = globalThis.process.platform === "win32";
const root = fs.mkdtempSync(join(tmpdir(), "cheby-test-"));
after(() => fs.rmSync(root, { recursive: true, force: true }));

const scope = (g) => fiber.scope_run$s(false, 0, 0, fn(g));
const within = (ms, g) => fiber.scope_run$s(true, 0, ms * 1_000_000, fn(g));
const sleep = (ms) => wait(time.sys_sleep(0, ms * 1_000_000));
const spawn = (s, g) => fiber.sys_spawn(s, fn(g));

const show = ({ t, f0 }) => (t === 1 ? `error ${f0.f0} ${f0.f1}`.trim() : f0);
function* text(child, which = 1) {
  const reader = process.sys_output(child, which);
  const got = show(yield* wait(process.sys_read_all(reader, 0)));
  $drop(reader);
  return typeof got === "string" ? got : new TextDecoder().decode($u8(got));
}
const finish = (child) => wait(process.sys_finish(child, 0));
const gone = (pid) => {
  try {
    globalThis.process.kill(pid, 0);
    return false;
  } catch {
    return true;
  }
};
/** The output of a child that runs to its end. */
function* output(...args) {
  const child = yield* started(...args);
  const got = [yield* text(child), yield* ending(child)];
  yield* finish(child);
  $drop(child);
  return got;
}

test("a child's output and its status are read", () =>
  value(function* () {
    assert.deepEqual(yield* output("echo", ["a b", "$HOME"]), ["a b $HOME\n", "code 0"]);
    assert.deepEqual(yield* output("sh", ["-c", "exit 3"]), ["", "code 3"]);
    // No process of Windows ends by a signal that is its own.
    if (!isWindows) {
      assert.deepEqual(yield* output("sh", ["-c", "kill -TERM $$"]), ["", "signal 15"]);
    }
    const big = yield* output("sh", ["-c", "head -c 3000000 /dev/zero"]);
    assert.deepEqual([big[0].length, big[1]], [3_000_000, "code 0"]);
  }));

test("a child's input, output and errors are pipes of their own", () =>
  value(function* () {
    const child = yield* sh("read a; echo \"got $a\"; echo oops >&2; cat", {
      stdin: PIPE,
      stderr: PIPE,
    });
    const writer = process.sys_stdin(child);
    const reader = process.sys_output(child, 1);
    const line = function* () {
      const got = show(yield* wait(process.sys_read_line(reader)));
      return typeof got === "string" ? got : got.t === 1 ? null : got.f0;
    };
    assert.equal(show(yield* wait(process.sys_write(writer, "x\xe9\n"))), undefined);
    assert.equal(yield* line(), "got x\xe9");
    const rest = $bytes(new TextEncoder().encode("one\r\ntwo"));
    assert.equal(show(yield* wait(process.sys_write_bytes(writer, rest, 0))), undefined);
    assert.equal(show(process.sys_close(writer)), undefined);
    assert.equal(show(process.sys_close(writer)), "error 12");
    assert.equal(show(yield* wait(process.sys_write(writer, "x"))), "error 12");
    assert.deepEqual([yield* line(), yield* line(), yield* line()], ["one", "two", null]);
    assert.equal(yield* text(child, 2), "oops\n");
    assert.equal(yield* ending(child), "code 0");
    assert.equal(yield* ending(child), "code 0");
    yield* finish(child);
    assert.equal(yield* ending(child), "error 12");
    assert.equal(yield* line(), "error 12");
    assert.equal(show(process.sys_signal(child, 1)), "error 12");
    for (const handle of [writer, reader, child]) $drop(handle);
  }));

test("a stream that is no pipe cannot be read or written", () =>
  value(function* () {
    const child = yield* sh("exit 0", { stdout: 1 });
    const writer = process.sys_stdin(child);
    const reader = process.sys_output(child, 2);
    assert.equal(show(yield* wait(process.sys_write(writer, "x"))), "error 13");
    assert.equal(show(process.sys_close(writer)), "error 13");
    assert.equal(show(yield* wait(process.sys_read_line(reader))), "error 13");
    yield* finish(child);
    for (const handle of [writer, reader, child]) $drop(handle);
  }));

test("standard error joins standard output in order", () =>
  value(function* () {
    const script = "echo 1; echo 2 >&2; echo 3; echo 4 >&2";
    const want = ["1\n2\n3\n4\n", "code 0"];
    assert.deepEqual(yield* output("sh", ["-c", script], { stderr: AS_STDOUT }), want);
    const path = join(root, "joined");
    const { f0: out } = file.sys_open(path, 1);
    const child = yield* sh(script, { stdout: out, stderr: AS_STDOUT });
    yield* ending(child);
    yield* finish(child);
    $drop(child);
    $drop(out);
    assert.equal(fs.readFileSync(path, "utf8"), "1\n2\n3\n4\n");
    // A socket's path has 103 bytes at most on macOS.
    const { env } = globalThis.process;
    const before = env.TMPDIR;
    env.TMPDIR = join(root, "long".repeat(30));
    fs.mkdirSync(env.TMPDIR);
    try {
      assert.deepEqual(yield* output("sh", ["-c", script], { stderr: AS_STDOUT }), want);
    } finally {
      if (before === undefined) delete env.TMPDIR;
      else env.TMPDIR = before;
    }
  }));

test("a child reads a file from where the program stopped", () =>
  value(function* () {
    const path = join(root, "input");
    fs.writeFileSync(path, "first\nsecond\nthird\n");
    const { f0: input } = file.sys_open(path, 0);
    assert.equal(show(file.sys_read_line(input)).f0, "first");
    assert.deepEqual(yield* output("head", ["-n", "1"], { stdin: input }), ["second\n", "code 0"]);
    assert.equal(show(yield* start("cat", [], { stdout: input })), "error 13");
    const { f0: out } = file.sys_open(join(root, "other"), 1);
    assert.equal(show(yield* start("cat", [], { stdin: out })), "error 13");
    file.sys_close(out);
    assert.equal(show(yield* start("cat", [], { stdout: out })), "error 12");
    $drop(input);
    $drop(out);
  }));

test("the program is found and refused as on native", () =>
  value(function* () {
    const no = function* (...args) {
      return show(yield* start(...args));
    };
    assert.equal(yield* no("no-such-program-here"), "error 1");
    assert.equal(yield* no("/no/such/program"), "error 1");
    const plain = join(root, "plain");
    fs.writeFileSync(plain, "", { mode: 0o644 });
    // Windows knows a program by its extension.
    assert.equal(yield* no(plain), isWindows ? "error 1" : "error 2");
    assert.equal(yield* no("true", [], { dir: "/no/such/dir" }), "error 1");
    assert.equal(yield* no("true", [], { dir: plain }), "error 0 Not a directory");
    assert.equal(yield* no(""), "error 13");
    assert.equal(yield* no("true", ["a\0b"]), "error 13");
    assert.equal(yield* no("true", [], { env: { "": "x" } }), "error 13");
    assert.equal(yield* no("true", [], { env: { "a=b": "x" } }), "error 13");
    const long = `error 0 ${isWindows ? "File name" : "Argument list"} too long`;
    assert.equal(yield* no("true", ["x".repeat(3_000_000)]), long);
    // It is searched in the child's PATH. Windows starts no script by its text.
    if (isWindows) return;
    fs.mkdirSync(join(root, "bin"));
    const path = join(root, "bin", "tool");
    fs.writeFileSync(path, "#!/bin/sh\necho tool\n", { mode: 0o644 });
    const env = { PATH: `/nowhere:${join(root, "bin")}` };
    assert.equal(yield* no("tool", [], { env }), "error 2");
    fs.chmodSync(path, 0o755);
    assert.deepEqual(yield* output("tool", [], { env }), ["tool\n", "code 0"]);
    // A script without `#!` is the shell's.
    fs.writeFileSync(path, "echo \"bare $1\"\n");
    assert.deepEqual(yield* output("tool", ["x"], { env }), ["bare x\n", "code 0"]);
    // A path with `/` starts at the program's directory, not at the child's.
    const here = globalThis.process.cwd();
    globalThis.process.chdir(root);
    try {
      assert.deepEqual(yield* output("bin/tool", ["y"], { dir: "/" }), ["bare y\n", "code 0"]);
    } finally {
      globalThis.process.chdir(here);
    }
  }));

test("the environment is inherited and edited, or empty", () =>
  value(function* () {
    globalThis.process.env.CHEBY_TEST_A = "a";
    const script = "echo \"[$CHEBY_TEST_A][$CHEBY_TEST_B]\"; pwd";
    const run = function* (options) {
      return (yield* output("sh", ["-c", script], options))[0];
    };
    const dir = fs.realpathSync(root);
    // The shell of Windows writes its own form of a path.
    const pwd = isWindows ? (yield* output("sh", ["-c", "pwd"], { dir }))[0].trim() : dir;
    assert.equal(yield* run({ env: { CHEBY_TEST_B: "b" }, dir }), `[a][b]\n${pwd}\n`);
    assert.equal(yield* run({ env: { CHEBY_TEST_A: null }, dir }), `[][]\n${pwd}\n`);
    const env = { A: "1" };
    if (isWindows) {
      // Windows's own programs need `SystemRoot`, and the search needs `PATH`.
      env.PATH = globalThis.process.env.PATH;
      const [text] = yield* output("env", [], { clear: true, env });
      // Node adds a few names that no edit can take away, such as USERNAME.
      const names = text.trim().split("\n").map((line) => line.replace(/=.*/, "").toUpperCase());
      for (const name of ["A", "SYSTEMROOT"]) assert.ok(names.includes(name));
      assert.ok(!names.includes("CHEBY_TEST_A"));
    } else {
      assert.deepEqual(yield* output("env", [], { clear: true, env }), ["A=1\n", "code 0"]);
    }
    delete globalThis.process.env.CHEBY_TEST_A;
  }));

test("a cancelled wait takes nothing, and signals reach the child", () =>
  value(function* () {
    const child = yield* sh("trap 'exit 7' TERM; echo ready; while :; do sleep 0.01; done");
    const reader = process.sys_output(child, 1);
    assert.equal(show(yield* wait(process.sys_read_line(reader))).f0, "ready");
    assert.equal((yield* within(10, () => ending(child))).t, 1);
    assert.equal(show(process.sys_signal(child, 1)), undefined);
    // Windows ends the child at once (D-3152).
    assert.equal(yield* ending(child), isWindows ? "signal 15" : "code 7");
    assert.equal(show(process.sys_signal(child, 1)), undefined);
    yield* finish(child);
    $drop(reader);
    $drop(child);
  }));

test("finish kills a child and wakes who uses it", () =>
  value(function* () {
    const child = yield* sh("sleep 100", { stdin: PIPE });
    const { pid } = child.process;
    const got = [];
    yield* scope(function* (s) {
      spawn(s, function* () {
        got.push(yield* text(child));
      });
      spawn(s, function* () {
        got.push(yield* ending(child));
      });
      yield* sleep(5);
      yield* finish(child);
      yield* finish(child);
      assert.equal(gone(pid), true);
    });
    assert.deepEqual(got, ["error 12", "error 12"]);
    $drop(child);
  }));

test("writing to a child that has ended is a broken pipe", () =>
  value(function* () {
    const child = yield* sh("exit 0", { stdin: PIPE });
    const writer = process.sys_stdin(child);
    yield* ending(child);
    assert.equal(show(yield* wait(process.sys_write(writer, "x".repeat(1_000_000)))), "error 14");
    yield* finish(child);
    $drop(writer);
    $drop(child);
  }));

test("output that was written before the end is read after it", () =>
  value(function* () {
    const child = yield* sh("head -c 50000 /dev/zero; echo end");
    assert.equal(yield* ending(child), "code 0");
    yield* sleep(20);
    assert.equal((yield* text(child)).length, 50_004);
    yield* finish(child);
    $drop(child);
  }));

test("the last release and the end of the program kill a child", async () => {
  const pids = [];
  await value(function* () {
    const dropped = yield* started("sleep", ["100"]);
    pids.push(dropped.process.pid);
    $drop(dropped);
    pids.push((yield* started("sleep", ["100"])).process.pid);
  });
  for (let i = 0; i < 100 && !pids.every(gone); i++) await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(pids.map(gone), [true, true]);
});

test("a child's inherited output goes where the program's goes", async () => {
  const got = { stdout: "", stderr: "" };
  const status = await startProgram(
    fn(function* () {
      const child = yield* sh("echo out; echo err >&2", { stdout: INHERIT, stderr: INHERIT });
      yield* ending(child);
      yield* finish(child);
      $drop(child);
    }),
    { stdout: (t) => (got.stdout += t), stderr: (t) => (got.stderr += t) },
    "app",
  );
  assert.deepEqual([status, got], [0, { stdout: "out\n", stderr: "err\n" }]);
});

test("the output of a child that the end stops joins the program's", async () => {
  let got = "";
  const main = fn(function* () {
    const child = yield* sh("echo early; echo ready >&2; sleep 100", { stdout: INHERIT, stderr: PIPE });
    const reader = process.sys_output(child, 2);
    yield* wait(process.sys_read_line(reader));
  });
  assert.equal(await startProgram(main, { stdout: (t) => (got += t) }, "app"), 0);
  assert.equal(got, "early\n");
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(got, "early\n");
});
