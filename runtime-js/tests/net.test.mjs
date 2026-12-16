import assert from "node:assert/strict";
import * as nodeNet from "node:net";
import { test } from "node:test";

import { $bytes, $u8 } from "../bytes.mjs";
import { $drop, $dup } from "../rt.mjs";
import * as fiber from "../../std/fiber.mjs";
import * as net from "../../std/net.mjs";
import * as time from "../../std/time.mjs";
import { fn, outcome, value, wait } from "./fibers.mjs";

const { scope_run$s: scopeRun } = fiber;
const scope = (g) => scopeRun(false, 0, 0, fn(g));
/** Runs `g` for at most `ms`. */
const within = (ms, g) => scopeRun(true, 0, ms * 1_000_000, fn(g));
const sleep = (ms) => wait(time.sys_sleep(0, ms * 1_000_000));
const spawn = (s, g) => fiber.sys_spawn(s, fn(g));

const bytes = (text) => $bytes(new TextEncoder().encode(text));
/** A result as its value, or "error KIND". */
const show = ({ t, f0 }) => (t === 1 ? `error ${f0.f0}` : f0);

function* ok(result) {
  const { t, f0 } = yield* wait(result);
  assert.equal(t, 0, `error ${f0?.f0} ${f0?.f1}`);
  return f0;
}
/** What a read gives: text, "end" or "error KIND". */
function* read(c, limit = 65_536) {
  const got = show(yield* wait(net.sys_read_bytes(c, limit)));
  if (typeof got === "string") return got;
  return got.t === 1 ? "end" : new TextDecoder().decode($u8(got.f0));
}
function* readAll(c) {
  let text = "";
  for (;;) {
    const got = yield* read(c);
    if (got === "end") return text;
    text += got;
  }
}
const write = (c, text) => wait(net.sys_write_bytes(c, bytes(text)));

/** A listener and both ends of a connection to it. */
function* pair() {
  const listener = yield* ok(net.sys_listen("127.0.0.1", 0));
  const client = yield* ok(net.sys_connect("127.0.0.1", net.sys_local_port(listener)));
  const server = yield* ok(net.sys_accept(listener));
  return { listener, client, server };
}
const release = ({ listener, client, server }) => {
  for (const handle of [client, server, listener]) $drop(handle);
};

test("both directions carry bytes, and each side closes alone", () =>
  value(function* () {
    const { client, server, ...rest } = yield* pair();
    yield* write(client, "hello world");
    assert.equal(yield* read(server, 5), "hello");
    assert.equal(yield* read(server, 100), " world");
    yield* ok(net.sys_shutdown_write(client));
    assert.equal(yield* read(server), "end");
    assert.equal(yield* read(server), "end");
    // The other direction still works.
    yield* write(server, "answer");
    assert.equal(yield* read(client), "answer");
    assert.equal(show(yield* write(client, "x")), "error 9");
    assert.equal(show(yield* wait(net.sys_shutdown_write(client))), undefined);
    assert.equal(show(net.sys_close(server)), undefined);
    assert.equal(show(net.sys_close(server)), "error 12");
    assert.equal(yield* read(server), "error 12");
    assert.equal(show(yield* write(server, "x")), "error 12");
    assert.equal(yield* read(client), "end");
    release({ client, server, ...rest });
  }));

test("a long write waits until the other side reads", () =>
  value(function* () {
    const ends = yield* pair();
    const text = "0123456789".repeat(1_500_000);
    yield* scope(function* (s) {
      let isWritten = false;
      spawn(s, function* () {
        yield* write(ends.client, text);
        isWritten = true;
        yield* ok(net.sys_shutdown_write(ends.client));
      });
      yield* sleep(30);
      assert.equal(isWritten, false);
      const got = yield* readAll(ends.server);
      assert.ok(got === text);
      assert.equal(isWritten, true);
    });
    release(ends);
  }));

test("reads and writes have the order in which fibers asked", () =>
  value(function* () {
    const ends = yield* pair();
    const got = [];
    yield* scope(function* (s) {
      for (let i = 0; i < 3; i++) {
        spawn(s, function* () {
          got.push([i, yield* read(ends.server, 2)]);
        });
      }
      yield* sleep(5);
      yield* write(ends.client, "aabbcc");
    });
    assert.deepEqual(got, [[0, "aa"], [1, "bb"], [2, "cc"]]);
    const parts = ["1", "2", "3"].map((c) => c.repeat(700_000));
    yield* scope(function* (s) {
      for (const part of parts) spawn(s, () => write(ends.client, part));
      let text = "";
      while (text.length < 2_100_000) text += yield* read(ends.server);
      assert.ok(text === parts.join(""));
    });
    release(ends);
  }));

test("a cancelled read loses no bytes", () =>
  value(function* () {
    const ends = yield* pair();
    const r = yield* within(10, function* () {
      yield* read(ends.server);
    });
    assert.equal(r.t, 1);
    yield* write(ends.client, "kept");
    assert.equal(yield* read(ends.server), "kept");
    // Cancelled in the same turn in which the bytes come.
    yield* scope(function* (s) {
      spawn(s, () => read(ends.server));
      yield* sleep(5);
      fiber.sys_cancel(s);
      yield* write(ends.client, "still here");
    });
    assert.equal(yield* read(ends.server), "still here");
    release(ends);
  }));

test("closing wakes the fibers that wait", () =>
  value(function* () {
    const ends = yield* pair();
    const got = [];
    yield* scope(function* (s) {
      spawn(s, function* () {
        got.push(yield* read(ends.server));
      });
      spawn(s, function* () {
        got.push(show(yield* write(ends.server, "x".repeat(20_000_000))));
      });
      spawn(s, function* () {
        got.push(show(yield* wait(net.sys_accept(ends.listener))));
      });
      yield* sleep(10);
      net.sys_close(ends.server);
      net.sys_close_listener(ends.listener);
    });
    assert.deepEqual(got.sort(), ["error 12", "error 12", "error 12"]);
    assert.equal(show(net.sys_close_listener(ends.listener)), "error 12");
    assert.equal(show(yield* wait(net.sys_accept(ends.listener))), "error 12");
    release(ends);
  }));

test("accept waits, and a cancelled one leaves the connection", () =>
  value(function* () {
    const listener = yield* ok(net.sys_listen("localhost", 0));
    const port = net.sys_local_port(listener);
    assert.equal((yield* within(10, () => wait(net.sys_accept(listener)))).t, 1);
    const a = yield* ok(net.sys_connect("localhost", port));
    const b = yield* ok(net.sys_connect("localhost", port));
    yield* write(a, "a");
    yield* write(b, "b");
    const first = yield* ok(net.sys_accept(listener));
    const second = yield* ok(net.sys_accept(listener));
    assert.deepEqual([yield* read(first), yield* read(second)], ["a", "b"]);
    for (const handle of [a, b, first, second, listener]) $drop(handle);
  }));

test("failures have native's kinds", () =>
  value(function* () {
    const listener = yield* ok(net.sys_listen("127.0.0.1", 0));
    const port = net.sys_local_port(listener);
    const failed = function* (result) {
      return show(yield* wait(result));
    };
    assert.equal(yield* failed(net.sys_listen("127.0.0.1", port)), "error 10");
    assert.equal(yield* failed(net.sys_listen("127.0.0.1", 65_536)), "error 13");
    assert.equal(yield* failed(net.sys_listen("", 0)), "error 13");
    assert.equal(yield* failed(net.sys_connect("a\0b", 1)), "error 13");
    assert.equal(yield* failed(net.sys_connect("no-such-host.invalid", 80)), "error 11");
    net.sys_close_listener(listener);
    assert.equal(yield* failed(net.sys_connect("127.0.0.1", port)), "error 8");
    $drop(listener);
  }));

test("a connection that nobody accepted is reset", () =>
  value(function* () {
    const listener = yield* ok(net.sys_listen("127.0.0.1", 0));
    const client = yield* ok(net.sys_connect("127.0.0.1", net.sys_local_port(listener)));
    yield* write(client, "x");
    yield* sleep(20);
    net.sys_close_listener(listener);
    assert.equal(yield* read(client), "error 9");
    $drop(client);
    $drop(listener);
  }));

test("the last release closes a connection", () =>
  value(function* () {
    const ends = yield* pair();
    const { socket } = ends.server;
    $drop($dup(ends.server));
    assert.equal(socket.destroyed, false);
    $drop(ends.server);
    assert.equal(socket.destroyed, true);
    assert.equal(yield* read(ends.client), "end");
    $drop(ends.client);
    $drop(ends.listener);
  }));

test("the end of the program closes what is open", async () => {
  const sockets = [];
  await value(function* () {
    const ends = yield* pair();
    sockets.push(ends.client.socket, ends.server.socket);
  });
  assert.deepEqual(sockets.map((s) => s.destroyed), [true, true]);
});

test("a wait on a connection is no deadlock while the host may answer", async () => {
  const server = nodeNet.createServer((socket) => {
    setTimeout(() => socket.end("late"), 100);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const result = await outcome(function* () {
    const c = yield* ok(net.sys_connect("127.0.0.1", server.address().port));
    const text = yield* readAll(c);
    $drop(c);
    return text;
  });
  server.close();
  assert.deepEqual([result.kind, result.value], ["value", "late"]);
});
