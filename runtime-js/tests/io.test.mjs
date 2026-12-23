import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import * as tls from "node:tls";
import { fileURLToPath } from "node:url";

const PROGRAMS = fileURLToPath(new URL("./host_programs.mjs", import.meta.url));
const CERTIFICATES = new URL("../../crates/cheby_runtime/tests/tls/", import.meta.url);

const root = fs.mkdtempSync(join(tmpdir(), "cheby-test-"));
after(() => fs.rmSync(root, { recursive: true, force: true }));

/**
 * Runs a program to its end. `input` is a file descriptor, or a function
 * that gets the program's standard input.
 */
const run = (name, { args = [], env = {}, input = (stdin) => stdin.end() } = {}) =>
  new Promise((resolve, reject) => {
    const isPipe = typeof input === "function";
    const child = spawn(process.execPath, [PROGRAMS, name, ...args], {
      env: { ...process.env, ...env },
      stdio: [isPipe ? "pipe" : input, "pipe", "pipe"],
    });
    const out = { stdout: "", stderr: "" };
    child.stdout.setEncoding("utf8").on("data", (text) => (out.stdout += text));
    child.stderr.setEncoding("utf8").on("data", (text) => (out.stderr += text));
    child.on("error", reject);
    child.on("close", (status, signal) => {
      if (isPipe) child.stdin.destroy();
      resolve({ ...out, status: status ?? signal });
    });
    if (isPipe) input(child.stdin, child.stdout);
  });
/** A descriptor that reads `text`. */
const fileOf = (text) => {
  const path = join(root, "stdin");
  fs.writeFileSync(path, text);
  return fs.openSync(path, "r");
};
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test("lines are read from a pipe and from a file", async () => {
  const text = "one\r\n\xe9\n\nlast";
  const want = { stdout: "one\n\xe9\n\nlast\nend\nend\n", stderr: "", status: 0 };
  const input = async (stdin) => {
    for (const byte of Buffer.from(text)) {
      stdin.write(Buffer.of(byte));
      await pause(1);
    }
    stdin.end();
  };
  assert.deepEqual(await run("lines", { input }), want);
  assert.deepEqual(await run("lines", { input: fileOf(text) }), want);
  assert.equal((await run("lines")).stdout, "end\nend\n");
  assert.equal((await run("lines", { input: "ignore" })).stdout, "end\nend\n");
});

test("handles of standard input share its buffer, and none closes it", async () => {
  const text = "abcdef\nsecond\nthird\n";
  const stdout = "abc\ndef\nsecond\nerror 13\nok\nerror 12\nthird\n";
  const want = { stdout, stderr: "", status: 0 };
  assert.deepEqual(await run("both", { input: (stdin) => stdin.end(text) }), want);
  assert.deepEqual(await run("both", { input: fileOf(text) }), want);
});

test("a cancelled read of standard input loses nothing and delays no end", async () => {
  const begin = performance.now();
  const input = async (stdin, stdout) => {
    await new Promise((resolve) => stdout.once("data", resolve));
    stdin.write("kept\n");
  };
  const want = { stdout: "cancelled 1\nkept\n", stderr: "", status: 4 };
  assert.deepEqual(await run("patience", { input }), want);
  assert.ok(performance.now() - begin < 5000);
});

test("a child that inherits standard input reads what the program did not", async () => {
  const lines = Array.from({ length: 5 }, (_, i) => `line ${i}\n`).join("");
  const { stdout, status } = await run("shared", { input: fileOf(lines) });
  assert.equal(status, 0);
  assert.equal(stdout.split("\n").slice(0, 2).join(), "line 0,line 1");
});

test("the end of the program ends its children", async () => {
  const { stdout, status } = await run("orphan");
  assert.equal(status, 0);
  await pause(20);
  assert.throws(() => process.kill(Number(stdout), 0), { code: "ESRCH" });
});

test("TLS trusts the host's authorities, and checks the name", async () => {
  const read = (name) => fs.readFileSync(new URL(name, CERTIFICATES));
  const server = tls.createServer(
    { key: read("leaf-key.pem"), cert: read("leaf.pem") },
    (socket) => socket.once("data", (data) => socket.end("got " + data)),
  );
  server.on("tlsClientError", () => {});
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const env = { NODE_EXTRA_CA_CERTS: fileURLToPath(new URL("ca.pem", CERTIFICATES)) };
  const said = async (host, options) =>
    (await run("tls", { args: [host, String(port)], ...options })).stdout;
  try {
    assert.equal(await said("localhost", { env }), "got ping end\n");
    assert.equal(await said("127.0.0.1", { env }), "got ping end\n");
    assert.equal(await said("localhost"), "error 100\n");
    // An address of this machine that the certificate does not name.
    if (process.platform === "linux") {
      const other = tls.createServer({ key: read("leaf-key.pem"), cert: read("leaf.pem") });
      other.on("tlsClientError", () => {});
      await new Promise((resolve) => other.listen(0, "127.0.0.2", resolve));
      const args = ["127.0.0.2", String(other.address().port)];
      assert.equal((await run("tls", { args, env })).stdout, "error 100\n");
      other.close();
    }
  } finally {
    server.close();
  }
});

// @decisions: D-2274, D-2305
test("a browser has no files, sockets or processes, and no input", async () => {
  const { stdout, stderr, status } = await run("browser", { env: { CHEBY_TEST_BROWSER: "1" } });
  assert.equal(stdout.replaceAll("error 15\n", "."), "end\n.........end\nout\nok\nok\n");
  assert.equal(stderr, "err\n");
  assert.equal(status, 0);
});

test("a browser sends requests with fetch", async () => {
  const { stdout, stderr } = await run("fetch", { env: { CHEBY_TEST_BROWSER: "1" } });
  assert.deepEqual(stdout.split("\n"), [
    '["http://a/","POST",[["accept","t\xc3\xa9"]],"x",false]',
    '[201,[["x-a","b"],["x-e","\xe9"]],[98,111,100,121]]',
    '["fail","POST",[["accept","t\xc3\xa9"]],null,false]',
    "error 0 no way",
    '["slow","POST",[["accept","t\xc3\xa9"]],null,false]',
    "1",
    "",
  ]);
  assert.equal(stderr, "aborted true");
});
