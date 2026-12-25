import assert from "node:assert/strict";
import * as fs from "node:fs";
import { test } from "node:test";

import { $bytes, $u8 } from "../bytes.mjs";
import { $capture } from "../host.mjs";
import { $listArray, $listOf } from "../list.mjs";
import { $dup } from "../rt.mjs";
import { $await, $callback, startRun } from "../sched.mjs";
import * as channel from "../../std/channel.mjs";
import * as fiber from "../../std/fiber.mjs";
import * as file from "../../std/file.mjs";
import * as io from "../../std/io.mjs";
import * as net from "../../std/net.mjs";
import * as process from "../../std/process.mjs";
import * as property from "../../std/property.mjs";
import * as selector from "../../std/selector.mjs";
import * as time from "../../std/time.mjs";
import { started } from "./children.mjs";
import { fn, outcome, value, wait } from "./fibers.mjs";

const { scope_run$s: scopeRun } = fiber;
const scope = (g) => scopeRun(false, 0, 0, fn(g));
const timeout = (ms, g) => scopeRun(true, 0, ms * 1_000_000, fn(g));
const spawn = (s, g) => fiber.sys_spawn(s, fn(g));
const sleep = (seconds) => wait(time.sys_sleep(seconds, 0), "sleep");
const join = (f) => wait(fiber.sys_join(f), "join");
const send = (tx, v, at = "send") => wait(channel.send(tx, v), at);
const receive = (rx, at = "receive") => wait(channel.receive(rx), at);
const ends = (capacity) => {
  const { f0, f1 } = channel.new(capacity);
  return [f0, f1];
};

const GENERATE = 0;
const LENIENT = 1;
const STRICT = 2;
const RENDER = 1;
const KEEP = 2;
const RACES = 4;
const FAULTS = 8;
const OVERRUN = 2;
const UNREAD = 8;
const ENDED = 128;

/** Runs `g` as the body of one case, as `run_case` of std/property.cheby does. */
function* runCase(g, { mode = GENERATE, record = [], world = [], stream = 1n, flags = RENDER } = {}) {
  property.sys_case_begin(mode, $listOf(record), $listOf(world), stream, flags);
  const ended = yield* scope(function* () {
    property.sys_case_enter();
    return yield* g();
  });
  let panic = null;
  if (ended.t === 1) {
    const { f0, f1, f2 } = fiber.take_failure();
    panic = f0 === 1 ? "cancelled" : `${f2}: ${f1}`;
  }
  const bits = yield* wait(property.sys_case_end(ended.t === 1));
  return {
    bits,
    value: ended.t === 0 ? ended.f0 : undefined,
    panic,
    world: [...$listArray(property.sys_run_world())],
    lines: property.sys_run_world_lines(),
    ending: property.sys_run_ending(),
  };
}

/** The value of `g`, which runs cases, in a program with a property. */
const inProperty = (g) =>
  value(function* () {
    assert.equal(property.sys_property_start(), 1);
    const result = yield* g();
    property.sys_property_end();
    return result;
  });

/** What one case with the body `g` gave. */
const oneCase = (g, options) => inProperty(() => runCase(g, options));

/** Two fibers that send their names. The case's value is the order. */
function* race() {
  const [tx, rx] = ends(2);
  return yield* scope(function* (s) {
    for (const name of ["a", "b"]) {
      spawn(s, function* () {
        yield* send(tx, name, name);
      });
    }
    const first = yield* receive(rx);
    const second = yield* receive(rx);
    return first.f0 + second.f0;
  });
}

test("a case takes its first candidates by default, and a choice moves the turn", async () => {
  const plain = await oneCase(race, { mode: LENIENT });
  assert.equal(plain.value.f0, "ab");
  assert.equal(plain.lines, "");
  // The first choice is at the body's receive: the second fiber acts.
  const other = await oneCase(race, { mode: LENIENT, world: [2] });
  assert.equal(other.value.f0, "ba");
  assert.match(other.lines, /^  switch at .* in channel::receive: fiber 3 acts \(spawned at /);
});

test("the choices of a generated case follow from its stream, and replay it", async () => {
  const orders = new Set();
  for (let stream = 1n; stream < 40n; stream++) {
    const first = await oneCase(race, { stream });
    const again = await oneCase(race, { stream });
    assert.deepEqual([again.world, again.lines], [first.world, first.lines]);
    const replayed = await oneCase(race, { mode: STRICT, world: first.world });
    assert.equal(replayed.value.f0, first.value.f0);
    assert.equal(replayed.lines, first.lines);
    assert.equal(replayed.bits, 0);
    orders.add(first.value.f0);
  }
  assert.deepEqual([...orders].sort(), ["ab", "ba"]);
});

test("a strict replay tells a choice that does not fit and one that is left", async () => {
  const tooMuch = await oneCase(race, { mode: STRICT, world: [9] });
  assert.equal(tooMuch.bits & OVERRUN, OVERRUN);
  const unread = await oneCase(function* () {}, { mode: STRICT, world: [0, 1] });
  assert.equal(unread.bits & UNREAD, UNREAD);
  const zeros = await oneCase(function* () {}, { mode: STRICT, world: [0, 0] });
  assert.equal(zeros.bits, 0);
});

test("fibers that all wait are a deadlock, which ends the case", async () => {
  const got = await oneCase(function* () {
    const [tx, rx] = ends(1);
    yield* scope(function* (s) {
      spawn(s, function* () {
        yield* receive(rx, "member");
      });
      yield* receive(rx, "body");
    });
    channel.sys_send_now(tx, 1);
  });
  assert.equal(got.bits & ENDED, ENDED);
  assert.equal(
    got.ending,
    "all fibers are blocked\n  blocked in channel::receive at body\n  blocked in channel::receive at member",
  );
});

test("time passes only when nobody can act", async () => {
  const before = performance.now();
  const got = await oneCase(function* () {
    const start = time.sys_now(0);
    assert.deepEqual([start.f0, start.f1], [946_684_800, 0]);
    yield* sleep(86_400);
    const end = time.sys_monotonic();
    return [end.f0, end.f1];
  });
  assert.deepEqual(got.value, [86_400, 0]);
  assert.ok(performance.now() - before < 2000);
});

test("a limit inside a case is one of its timers, in their order", async () => {
  const got = await oneCase(function* () {
    const log = [];
    const result = yield* timeout(500, function* (s) {
      spawn(s, function* () {
        yield* wait(time.sys_sleep(0, 400_000_000));
        log.push("slept");
      });
      yield* sleep(1);
      log.push("never");
    });
    log.push(result.t, fiber.take_failure().f0, time.sys_monotonic().f1);
    return log;
  });
  assert.deepEqual(got.value, ["slept", 1, 1, 500_000_000]);
});

test("a timer can fire early when the timers race", async () => {
  const body = function* () {
    const result = yield* timeout(1, function* () {
      yield* wait(fiber.sys_yield_now(), "yield");
      yield* wait(fiber.sys_yield_now(), "yield");
      return 1;
    });
    return result.t;
  };
  const plain = await oneCase(body, { mode: LENIENT, world: [1] });
  assert.equal(plain.value, 0);
  const raced = await oneCase(body, { mode: LENIENT, world: [1], flags: RENDER | RACES });
  assert.equal(raced.value, 1);
  assert.match(raced.lines, /^  timer of fiber::timeout fired early at /);
});

// @decisions: D-2313
test("a loop that only looks ends with the limit of decisions", async () => {
  const got = await oneCase(function* () {
    const [tx, rx] = ends(1);
    while (channel.sys_receive_now(rx).t === 1);
    $dup(tx);
  });
  assert.equal(got.ending, "case did not finish in 100000 decisions");
});

test("a handle from outside the case is refused inside it", async () => {
  const panic = await inProperty(function* () {
    const [tx, rx] = ends(1);
    const inside = yield* runCase(function* () {
      yield* send(tx, 1);
    });
    assert.match(inside.panic, /a Sender from outside the case was used inside it$/);
    const now = yield* runCase(function* () {
      channel.sys_receive_now(rx);
    });
    return now.panic;
  });
  assert.match(panic, /a Receiver from outside the case was used inside it$/);
});

test("a handle of a case that has ended still works outside", () =>
  inProperty(function* () {
    let kept;
    yield* runCase(function* () {
      kept = ends(1);
    });
    const [tx, rx] = kept;
    yield* send(tx, 7);
    const { f0 } = yield* receive(rx);
    assert.equal(f0, 7);
  }));

test("a select chooses among the arms that are ready", async () => {
  const body = function* () {
    const [tx1, rx1] = ends(1);
    const [tx2, rx2] = ends(1);
    yield* send(tx1, 1);
    yield* send(tx2, 2);
    const arms = selector.sys_add_receive(
      selector.sys_add_receive(selector.sys_new(), rx1, "one"),
      rx2,
      "two",
    );
    return yield* wait(selector.sys_wait(arms), "select");
  };
  const first = await oneCase(body, { mode: LENIENT });
  assert.deepEqual([first.panic, first.world], [null, [0]]);
  const other = await oneCase(body, { mode: LENIENT, world: [1] });
  assert.match(other.lines, /^  select at .*: arm 2 of 2\n$/);
});

// @decisions: D-2314
test("a promise is waited for inside the fiber's turn", async () => {
  const log = [];
  const got = await oneCase(
    function* () {
      yield* scope(function* (s) {
        spawn(s, function* () {
          log.push("member");
        });
        const later = new Promise((resolve) => setTimeout(resolve, 5, "value"));
        log.push(yield* wait($await(later, "later", "x")));
      });
    },
    { mode: LENIENT },
  );
  assert.equal(got.panic, null);
  assert.deepEqual(log, ["value", "member"]);
});

// @decisions: D-2314
test("a function that foreign code calls runs in the case, until that has ended", async () => {
  const log = [];
  let call;
  await oneCase(function* () {
    call = $callback(
      fn(function* (x) {
        log.push(x);
      }),
      [null],
    );
    const asked = new Promise((resolve) => {
      setTimeout(() => {
        call("inside");
        setTimeout(resolve, 5);
      }, 1);
    });
    yield* wait($await(asked, "asked", "x"));
  });
  call("after");
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(log, ["inside"]);
});

test("an exit and a detached fiber's panic end the case", async () => {
  const left = await oneCase(function* () {
    process.sys_exit(300);
  });
  assert.equal(left.ending, "process::exit called with status 255");
  const detached = await oneCase(function* () {
    const [tx, rx] = ends(1);
    fiber.sys_spawn_detached(() => fiber.sys_raise("boom", "here"));
    yield* receive(rx);
    $dup(tx);
  });
  assert.equal(detached.ending, "panicked at here:\nboom");
});

test("the end of a case waits for its detached fibers, which it cancels", async () => {
  const log = [];
  await inProperty(function* () {
    yield* runCase(
      function* () {
        fiber.sys_spawn_detached(
          fn(function* () {
            try {
              yield* sleep(1000);
            } finally {
              log.push("cancelled");
            }
          }),
        );
        yield* wait(fiber.sys_yield_now());
      },
      { mode: LENIENT },
    );
    log.push("over");
  });
  assert.deepEqual(log, ["cancelled", "over"]);
});

test("a limit around a property ends its case and the property", () =>
  value(function* () {
    const result = yield* timeout(20, function* () {
      property.sys_property_start();
      yield* runCase(function* () {
        yield* wait($await(new Promise(() => {}), "never", "x"));
      });
    });
    assert.equal(result.t, 1);
    assert.equal(fiber.take_failure().f0, 1);
    assert.equal(property.sys_case_open(), false);
    // The property is over, so that another one can run.
    assert.equal(property.sys_property_start(), 2);
    property.sys_property_end();
  }));

test("a property that a fiber leaves open ends with the fiber", () =>
  value(function* () {
    const result = yield* scope(function* (s) {
      spawn(s, function* () {
        property.sys_property_start();
        property.sys_case_begin(GENERATE, $listOf([]), $listOf([]), 1n, 0);
        fiber.sys_raise("boom", "here");
      });
    });
    assert.equal(result.t, 1);
    assert.equal(fiber.take_failure().f1, "boom");
    assert.equal(property.sys_property_start(), 2);
    property.sys_property_end();
  }));

test("the choices of the draws are read, checked and recorded", () =>
  inProperty(function* () {
    const got = yield* runCase(
      function* () {
        assert.equal(property.sys_case_draw_begin(), 3);
        assert.equal(property.sys_case_draw_begin(), -2);
        assert.equal(property.sys_case_read(10), 4);
        property.sys_case_note(-1);
        property.sys_case_note(4);
        // Beyond the bound: a lenient replay takes the bound.
        assert.equal(property.sys_case_read(5), 5);
        property.sys_case_note(5);
        property.sys_case_note(-2);
        property.sys_case_draw_end("  draw at x: 1", "1");
        property.sys_case_draw_end("", "unseen");
        assert.equal(property.sys_case_read(5), -1);
        assert.equal(property.sys_case_tick(), 1);
        assert.equal(property.sys_case_fiber(), 1);
        for (const label of ["\u{1f600}", "\u{ffff}", "a", "a"]) property.sys_case_label(label);
      },
      { mode: LENIENT, record: [4, 9] },
    );
    assert.equal(got.panic, null);
    assert.deepEqual([...$listArray(property.sys_run_record())], [4, 5]);
    const [span] = $listArray(property.sys_run_spans());
    assert.deepEqual([span.f0, span.f1], [0, 2]);
    assert.deepEqual([...$listArray(property.sys_run_labels())], ["a", "\u{ffff}", "\u{1f600}"]);
    assert.equal(property.sys_run_draws(), "  draw at x: 1\n");
  }));

test("a step of a machine stops at the end of its record", async () => {
  const body = function* () {
    property.sys_case_note(-3);
    return property.sys_case_read(5);
  };
  const strict = await oneCase(body, { mode: STRICT });
  assert.deepEqual([strict.value, strict.bits], [0, 0]);
  const lenient = await oneCase(body, { mode: LENIENT });
  assert.deepEqual([lenient.value, lenient.bits], [-1, OVERRUN]);
});

test("the session gives a test's settings and takes what its properties tell", async () => {
  const given = {
    seed: 12,
    cases: 7,
    name: "app::test",
    entries: [
      { index: 3, property: 1, token: "tok" },
      { index: 4, property: 2, token: "other" },
    ],
  };
  const session = JSON.parse(JSON.stringify(given));
  const main = fn(function* () {
    assert.equal(property.sys_property_start(), 1);
    assert.equal(property.sys_property_start(), 0);
    assert.equal(property.sys_session_seed(), 12);
    assert.equal(property.sys_session_cases(), 7);
    assert.equal(property.sys_session_name(), "app::test");
    const [entry] = $listArray(property.sys_session_entries(1));
    assert.deepEqual([entry.f0, entry.f1], [3, "tok"]);
    yield* runCase(function* () {
      property.sys_case_draw_begin();
      property.sys_case_draw_end("  draw at x: 1", "1");
    });
    property.sys_session_verdict(3, 1);
    property.sys_session_verdict(4, 2);
    property.sys_session_record(1, "new", -1, 2);
    property.sys_session_record(1, "newer", 3, 0);
    property.sys_property_end();
  });
  const ended = await startRun(main, true, session);
  assert.equal(ended.kind, "value", String(ended.error?.stack));
  assert.deepEqual(JSON.parse(JSON.stringify(session)), {
    ...given,
    started: 1,
    verdicts: [
      { index: 3, verdict: "failed", draws: ["1"] },
      { index: 4, verdict: "unfollowable", draws: [] },
    ],
    recorded: [
      { property: 1, token: "new", draws: ["1"], replaces: null, target: "js" },
      { property: 1, token: "newer", draws: ["1"], replaces: 3, target: null },
    ],
  });
});

test("without a session a property has seed 0 and 100 cases", () =>
  inProperty(function* () {
    assert.equal(property.sys_session_seed(), 0);
    assert.equal(property.sys_session_cases(), 100);
    assert.equal(property.sys_session_name(), "");
    assert.equal(property.sys_session_entries(1).n, 0);
    property.sys_session_verdict(1, 0);
  }));

test("a failure panics with the report", async () => {
  const ended = await outcome(function* () {
    property.sys_property_start();
    yield* runCase(function* () {
      fiber.sys_raise("boom", "here");
    });
    property.sys_fail("the report", true, "a.cheby", 3, 4);
  });
  assert.equal(ended.kind, "panic");
  assert.equal(ended.panic.message, "the report");
  assert.equal(ended.panic.location, "a.cheby:3:4");
});

test("a case is silent under a host that captures output, unless it is shown", async () => {
  const lines = (flags) =>
    inProperty(function* () {
      yield* runCase(
        function* () {
          io.println("inside");
          yield* wait(fiber.sys_yield_now());
          io.println("again");
        },
        { flags },
      );
      io.println("outside");
    });
  let text = "";
  const take = (data) => {
    text += typeof data === "string" ? data : new TextDecoder().decode(data);
  };
  const restore = $capture(take, take);
  try {
    await lines(0);
    await lines(KEEP);
  } finally {
    restore();
  }
  assert.equal(text, "outside\ninside\nagain\noutside\n");
});

test("the temporary directories of a case go with it", async () => {
  let path;
  const got = await oneCase(function* () {
    path = file.sys_create_temp_dir().f0;
    fs.writeFileSync(path + "/x", "x");
  });
  assert.equal(got.panic, null);
  assert.ok(!fs.existsSync(path));
});

// @decisions: D-2314
test("the children of a case end with it", async () => {
  let pid;
  const before = performance.now();
  const got = await oneCase(function* () {
    const child = yield* started("sh", ["-c", "echo $$; exec sleep 100"]);
    const line = yield* wait(process.sys_read_line(process.sys_output(child, 1)));
    pid = Number(line.f0.f0);
  });
  assert.equal(got.panic, null);
  assert.ok(performance.now() - before < 5000);
  assert.throws(() => globalThis.process.kill(pid, 0), { code: "ESRCH" });
});

// The network of a case

const text = (bytes) => new TextDecoder().decode($u8(bytes));
const bytes = (s) => $bytes(new TextEncoder().encode(s));
const show = ({ t, f0 }) => (t === 1 ? `error ${f0.f0}` : f0);
function* ok(result) {
  const { t, f0 } = yield* wait(result, "net");
  assert.equal(t, 0, `error ${f0?.f0}`);
  return f0;
}
function* read(c, limit = 65_536) {
  const got = show(yield* wait(net.sys_read_bytes(c, limit), "read"));
  return typeof got === "string" ? got : got.t === 1 ? "end" : text(got.f0);
}
const write = (c, s) => wait(net.sys_write_bytes(c, bytes(s)), "write");
const connect = function* (host, port) {
  return show(yield* wait(net.sys_connect(host, port), "connect"));
};

function* pair() {
  const listener = yield* ok(net.sys_listen("127.0.0.1", 0));
  const client = yield* ok(net.sys_connect("localhost", net.sys_local_port(listener)));
  const server = yield* ok(net.sys_accept(listener));
  return { listener, client, server };
}

test("the fibers of a case talk over its own network", async () => {
  const got = await oneCase(
    function* () {
      const { listener, client, server } = yield* pair();
      assert.equal(net.sys_local_port(listener), 49_152);
      yield* write(client, "hello world");
      assert.equal(yield* read(server, 5), "hello");
      assert.equal(yield* read(server), " world");
      yield* ok(net.sys_shutdown_write(client));
      assert.equal(yield* read(server), "end");
      yield* write(server, "unread");
      // Closing with unread bytes resets the peer.
      assert.equal(show(net.sys_close(client)), undefined);
      assert.equal(show(net.sys_close(client)), "error 12");
      assert.equal(show(yield* write(server, "x")), "error 9");
      assert.equal(show(net.sys_close_listener(listener)), undefined);
      assert.equal(yield* connect("127.0.0.1", 49_152), "error 8");
      assert.equal(yield* connect("", 1), "error 13");
      assert.equal(show(yield* wait(net.sys_connect_tls("localhost", 443))), "error 100");
    },
    { mode: LENIENT },
  );
  assert.equal(got.panic, null);
});

test("an address of a case is equal in each of its forms", async () => {
  const listen = function* (host, port) {
    return show(yield* wait(net.sys_listen(host, port)));
  };
  const got = await oneCase(
    function* () {
      yield* listen("::ffff:10.0.0.1", 80);
      assert.equal(yield* listen("10.0.0.1", 80), "error 10");
      yield* listen("2001:DB8::1", 80);
      assert.equal(yield* listen("2001:db8:0:0:0:0:0:1", 80), "error 10");
      yield* listen("Example.com", 80);
      assert.equal(yield* listen("example.COM", 80), "error 10");
      assert.equal(yield* listen("0.0.0.0", 80), "error 10");
      const any = yield* listen("::", 81);
      assert.equal(yield* listen("::1", 81), "error 10");
      yield* ok(net.sys_connect("any.name", 81));
      assert.equal(net.sys_local_port(any), 81);
    },
    { mode: LENIENT },
  );
  assert.equal(got.panic, null);
});

/** A write and a read. The case's value is how the write ended and what came. */
const exchange = function* () {
  const { client, server } = yield* pair();
  const sent = show(yield* write(client, "hello"));
  return [sent, yield* read(server)];
};

test("short reads and pieces are choices of the case", async () => {
  const plain = await oneCase(exchange, { mode: LENIENT });
  assert.deepEqual(plain.value, [undefined, "hello"]);
  assert.deepEqual(plain.world, [0, 0]);
  const short = await oneCase(exchange, { mode: LENIENT, world: [0, 2] });
  assert.deepEqual(short.value, [undefined, "hel"]);
  assert.match(short.lines, /^  short read at .* in net::read_bytes: 3 of 5 bytes\n$/);
  const cut = await oneCase(exchange, { mode: LENIENT, world: [4] });
  assert.deepEqual(cut.value, [undefined, "hello"]);
  assert.match(cut.lines, /^  pieces at .* in net::write_bytes: 5 bytes in 5 pieces\n$/);
});

test("the network of a case fails where the case chooses it", async () => {
  const flags = RENDER | FAULTS;
  const refused = await oneCase(
    function* () {
      yield* ok(net.sys_listen("a", 80));
      return yield* connect("a", 80);
    },
    { mode: LENIENT, world: [1], flags },
  );
  assert.equal(refused.value, "error 8");
  assert.match(refused.lines, /^  refused at .* in net::connect\n$/);
  const reset = await oneCase(exchange, { mode: LENIENT, world: [0, 1], flags });
  assert.deepEqual(reset.value, ["error 9", "error 9"]);
  const late = await oneCase(
    function* () {
      const [, got] = yield* exchange();
      return [got, time.sys_monotonic().f1];
    },
    // The connection, the reset, the pieces, and then the delay of one piece.
    { mode: LENIENT, world: [0, 0, 0, 3], flags },
  );
  assert.deepEqual(late.value, ["hello", 100_000_000]);
  assert.match(late.lines, /: piece 1 arrives after 100ms\n$/);
});

test("a write waits for room, and a cancelled one gives the turn on", async () => {
  const got = await oneCase(
    function* () {
      const { client, server } = yield* pair();
      yield* write(client, "x".repeat(65_536));
      const late = yield* timeout(10, () => write(client, "lost"));
      assert.equal(late.t, 1);
      const result = yield* scope(function* (s) {
        const writer = spawn(s, function* () {
          return show(yield* write(client, "y".repeat(70_000)));
        });
        let length = 0;
        while (length < 135_536) length += (yield* read(server)).length;
        assert.equal(yield* join(writer), undefined);
        return length;
      });
      return result.f0;
    },
    { mode: LENIENT },
  );
  assert.equal(got.panic, null);
  assert.equal(got.value, 135_536);
});

test("a connection of a case that has ended goes on without choices", () =>
  inProperty(function* () {
    let kept;
    const got = yield* runCase(
      function* () {
        kept = yield* pair();
        yield* write(kept.client, "late");
      },
      { mode: LENIENT, world: [0, 0, 0, 3], flags: RENDER | FAULTS },
    );
    assert.equal(got.panic, null);
    assert.equal(yield* read(kept.server), "late");
    const result = yield* scope(function* (s) {
      spawn(s, () => write(kept.client, "again"));
      return yield* read(kept.server);
    });
    assert.equal(result.f0, "again");
  }));
