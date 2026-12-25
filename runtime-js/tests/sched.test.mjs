import assert from "node:assert/strict";
import { test } from "node:test";

import { $drop, $dup, $f, $fc, $Panic, $T2 } from "../rt.mjs";
import { $positions } from "../report.mjs";
import {
  $await,
  $callback,
  after,
  cancelRun,
  checkCancel,
  current,
  derive,
  onEnd,
  park,
  self,
  startRun,
  stopTimer,
  wake,
} from "../sched.mjs";
import * as channel from "../../std/channel.mjs";
import * as context from "../../std/context.mjs";
import * as fiber from "../../std/fiber.mjs";
import * as selector from "../../std/selector.mjs";
import * as time from "../../std/time.mjs";
import { fn, outcome, value, wait } from "./fibers.mjs";

const { scope_run$s: scopeRun } = fiber;
const scope = (g) => scopeRun(false, 0, 0, fn(g));
const timeout = (ms, g) => scopeRun(true, 0, ms * 1_000_000, fn(g));
const sleep = (ms) => wait(time.sys_sleep(0, ms * 1_000_000));
const join = (f) => wait(fiber.sys_join(f));
const send = (tx, v) => wait(channel.send(tx, v));
const receive = (rx) => wait(channel.receive(rx));
const ends = (capacity) => {
  const { f0, f1 } = channel.new(capacity);
  return [f0, f1];
};
const failure = () => {
  const { f0, f1, f2 } = fiber.take_failure();
  return [f0, f1, f2];
};

test("a scope gives the body's value after its fibers have ended", async () => {
  const log = [];
  const result = await value(function* () {
    const r = yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(function* () {
        yield* sleep(5);
        log.push("slow");
      }));
      fiber.sys_spawn(s, () => log.push("plain"));
      log.push("body");
      return 42;
    });
    log.push("after");
    return r;
  });
  assert.equal(result.t, 0);
  assert.equal(result.f0, 42);
  assert.deepEqual(log, ["body", "plain", "slow", "after"]);
});

test("join gives the value each time, also after the end", async () => {
  const got = await value(function* () {
    const r = yield* scope(function* (s) {
      const f = fiber.sys_spawn(s, fn(function* () {
        yield* sleep(2);
        return "v";
      }));
      return [yield* join(f), yield* join(f)];
    });
    return r.f0;
  });
  assert.deepEqual(got, ["v", "v"]);
});

test("the first panic fails the scope and cancels the other fibers", async () => {
  const log = [];
  const got = await value(function* () {
    const r = yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(function* () {
        try {
          yield* sleep(10_000);
        } finally {
          log.push("cancelled");
        }
      }));
      fiber.sys_spawn(s, () => fiber.sys_raise("boom", "a.cheby:1:2"));
      yield* sleep(10_000);
    });
    return [r.t, r.f0, ...failure()];
  });
  assert.deepEqual(got, [1, undefined, 0, "boom", "a.cheby:1:2"]);
  assert.deepEqual(log, ["cancelled"]);
});

test("a panic of the body is caught after the fibers were cancelled", async () => {
  const got = await value(function* () {
    const r = yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(() => sleep(10_000)));
      yield* wait(fiber.sys_yield_now());
      fiber.sys_raise("body", "b:1:1");
    });
    return [r.t, ...failure()];
  });
  assert.deepEqual(got, [1, 0, "body", "b:1:1"]);
});

test("a joiner outside the scope panics, and one inside is cancelled", async () => {
  const got = await value(function* () {
    const inside = [];
    const outer = yield* scope(function* (o) {
      let failed;
      const r = yield* scope(function* (s) {
        failed = fiber.sys_spawn(s, fn(function* () {
          yield* wait(fiber.sys_yield_now());
          fiber.sys_raise("x", "x:1:1");
        }));
        fiber.sys_spawn(s, fn(function* () {
          try {
            yield* join(failed);
          } catch (e) {
            inside.push(e instanceof $Panic);
            throw e;
          }
        }));
      });
      assert.equal(r.t, 1);
      yield* join(failed);
    });
    return [outer.t, inside, ...failure()];
  });
  assert.deepEqual(got, [1, [false], 0, "joined fiber failed", "<unknown location>"]);
});

test("timeout gives the value in time, and its failure is of kind 1", async () => {
  const got = await value(function* () {
    const fast = yield* timeout(1000, function* () {
      yield* sleep(1);
      return 1;
    });
    const slow = yield* timeout(3, function* (s) {
      fiber.sys_spawn(s, fn(() => sleep(10_000)));
      yield* sleep(10_000);
    });
    const why = failure();
    const past = yield* scopeRun(true, -1, 0, fn(() => sleep(1)));
    const busy = yield* scopeRun(true, 0, 0, () => "no wait");
    return [fast.f0, slow.t, ...why, past.t, busy.f0];
  });
  assert.deepEqual(got, [1, 1, 1, "", "", 1, "no wait"]);
});

test("the outer of two limits that pass ends both scopes", async () => {
  const got = await value(function* () {
    let inner = "never";
    const r = yield* timeout(3, function* () {
      inner = yield* timeout(10_000, () => sleep(10_000));
    });
    return [r.t, inner];
  });
  assert.deepEqual(got, [1, "never"]);
});

test("cancel ends the fibers so far, and the scope goes on", async () => {
  const got = await value(function* () {
    const log = [];
    const r = yield* scope(function* (s) {
      const f = fiber.sys_spawn(s, fn(function* () {
        const inner = yield* scope(() => sleep(10_000));
        log.push(inner);
      }));
      yield* wait(fiber.sys_yield_now());
      fiber.sys_cancel(s);
      const late = fiber.sys_spawn(s, () => "late");
      log.push(yield* join(late));
      return f;
    });
    return [r.t, log];
  });
  assert.deepEqual(got, [0, ["late"]]);
});

test("a fiber that cancels its own scope unwinds at once", async () => {
  const got = await value(function* () {
    const log = [];
    const r = yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(function* () {
        fiber.sys_cancel(s);
        log.push("not reached");
      }));
    });
    return [r.t, log];
  });
  assert.deepEqual(got, [0, []]);
});

test("a fiber spawned into a failed scope never starts", async () => {
  const log = [];
  const got = await value(function* () {
    const r = yield* scope(function* (s) {
      fiber.sys_spawn(s, () => fiber.sys_raise("x", "x:1:1"));
      try {
        yield* sleep(10_000);
      } finally {
        fiber.sys_spawn(s, () => log.push("ran"));
      }
    });
    return r.t;
  });
  assert.equal(got, 1);
  assert.deepEqual(log, []);
});

test("a spawn into an ended scope panics", async () => {
  const got = await outcome(function* () {
    let kept;
    yield* scope((s) => {
      kept = s;
      return (function* () {})();
    });
    fiber.sys_spawn(kept, () => {});
  });
  assert.equal(got.kind, "panic");
  assert.equal(got.panic.message, "spawn into a scope that has ended");
});

test("a buffered channel keeps the order and closes with its last sender", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(2);
    const seen = [];
    yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(function* () {
        for (let i = 0; i < 10; i++) yield* send(tx, i);
        $drop(tx);
      }));
      for (;;) {
        const r = yield* receive(rx);
        if (r.t === 1) break;
        seen.push(r.f0);
      }
    });
    return seen;
  });
  assert.deepEqual(got, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
});

test("a buffer that grows keeps its order", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(1000);
    const seen = [];
    for (let i = 0; i < 3; i++) yield* send(tx, i);
    for (let i = 0; i < 2; i++) seen.push((yield* receive(rx)).f0);
    for (let i = 3; i < 40; i++) yield* send(tx, i);
    for (let i = 2; i < 40; i++) seen.push((yield* receive(rx)).f0);
    return seen;
  });
  assert.deepEqual(got, Array.from({ length: 40 }, (_, i) => i));
});

test("a send whose receiver is gone gives the value back", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(0);
    let waiting;
    yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(function* () {
        waiting = yield* send(tx, "kept");
      }));
      yield* wait(fiber.sys_yield_now());
      $drop(rx);
    });
    const after = yield* send(tx, "lost");
    return [waiting.t, waiting.f0, after.t, after.f0, channel.sys_send_now(tx, 1)];
  });
  assert.deepEqual(got, [1, "kept", 1, "lost", 2]);
});

test("the forms that do not wait", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(1);
    const out = [channel.sys_receive_now(rx).t];
    out.push(channel.sys_send_now(tx, "a"), channel.sys_send_now(tx, "b"));
    out.push(channel.sys_receive_now(rx).f0.f0);
    $drop(tx);
    out.push(channel.sys_receive_now(rx).f0.t);
    return out;
  });
  assert.deepEqual(got, [1, 0, 1, "a", 1]);
});

test("a cancelled send and a cancelled receive leave the channel alone", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(0);
    yield* timeout(1, () => send(tx, "gone"));
    yield* timeout(1, () => receive(rx));
    const seen = [];
    yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(() => send(tx, "here")));
      seen.push((yield* receive(rx)).f0);
    });
    return seen;
  });
  assert.deepEqual(got, ["here"]);
});

test("a handle that a channel carries is counted", async () => {
  const got = await value(function* () {
    const [tx, rx] = ends(1);
    const [tx2, rx2] = ends(1);
    const pair = $f(new $T2(1, tx2));
    assert.equal(pair.h, 1);
    yield* send(tx, pair);
    assert.equal(pair.h, 2);
    $drop(pair);
    const r = yield* receive(rx);
    assert.equal(r.h, 1);
    assert.equal(channel.sys_receive_now(rx2).t, 1);
    $drop(r);
    assert.equal(pair.h, 0);
    const closed = channel.sys_receive_now(rx2).f0.t;
    // A value left in the buffer goes with the receiver.
    const [tx3, rx3] = ends(1);
    yield* send(tx, tx3);
    $drop(tx3);
    assert.equal(channel.sys_receive_now(rx3).t, 1);
    $drop(rx);
    return [closed, channel.sys_receive_now(rx3).f0.t];
  });
  assert.deepEqual(got, [1, 1]);
});

const selected = function* (rx, s) {
  const apply = yield* wait(selector.sys_wait(s));
  return apply(rx);
};

test("a selector takes from a ready arm, and each gets its turn", async () => {
  const got = await value(function* () {
    const [tx1, rx1] = ends(1000);
    const [tx2, rx2] = ends(1000);
    for (let i = 0; i < 1000; i++) {
      yield* send(tx1, i);
      yield* send(tx2, i);
    }
    let s = selector.sys_new();
    s = selector.sys_add_receive(s, rx1, () => ["a", selector.take_selected(rx1)]);
    s = selector.sys_add_receive(s, rx2, () => ["b", selector.take_selected(rx2)]);
    const counts = { a: 0, b: 0 };
    for (let i = 0; i < 1000; i++) {
      const [name, r] = yield* selected(null, s);
      assert.equal(r.f0, counts[name]);
      counts[name]++;
    }
    return counts;
  });
  assert.ok(got.a > 400 && got.b > 400, JSON.stringify(got));
});

test("a waiting selector is won once, by a value, a closed channel or a timer", async () => {
  const got = await value(function* () {
    const [tx1, rx1] = ends(0);
    const [tx2, rx2] = ends(0);
    let s = selector.sys_new();
    s = selector.sys_add_receive(s, rx1, () => ["a", selector.take_selected(rx1)]);
    s = selector.sys_add_receive(s, rx2, () => ["b", selector.take_selected(rx2)]);
    s = selector.sys_add_after(s, 0, 5_000_000, () => ["late"]);
    const out = [];
    yield* scope(function* (o) {
      fiber.sys_spawn(o, fn(function* () {
        assert.equal((yield* send(tx2, 7)).t, 0);
      }));
      const [name, r] = yield* selected(null, s);
      out.push(name, r.f0);
      // The entries of the won wait are gone from both channels.
      assert.equal(channel.sys_send_now(tx1, 0), 1);
      assert.equal(channel.sys_send_now(tx2, 0), 1);
      out.push(...(yield* selected(null, s)));
      fiber.sys_spawn(o, () => $drop(tx1));
      const [closed, e] = yield* selected(null, s);
      out.push(closed, e.t);
    });
    return out;
  });
  assert.deepEqual(got, ["b", 7, "late", "a", 1]);
});

test("a selector that does not wait", async () => {
  const got = await value(function* () {
    const [, rx] = ends(0);
    const s = selector.sys_add_receive(selector.sys_new(), rx, () => "x");
    const now = selector.sys_add_after(s, 0, 0, () => "now");
    return [selector.sys_select_now(s).t, selector.sys_select_now(now).f0()];
  });
  assert.deepEqual(got, [1, "now"]);
});

test("timers go off in the order of their times", async () => {
  const log = [];
  const timers = Array.from({ length: 50 }, (_, i) =>
    after(1 + ((i * 37) % 50) / 10, (at) => log.push(at), i),
  );
  const gone = [3, 14, 15, 49, 0, 27];
  for (const i of gone) stopTimer(timers[i]);
  await value(() => sleep(12));
  const expected = timers.keys().filter((i) => !gone.includes(i)).toArray();
  expected.sort((i, j) => timers[i].due - timers[j].due || i - j);
  assert.deepEqual(log, expected);
});

test("a sleep never ends early", async () => {
  await value(function* () {
    for (const ms of [0.1, 1, 2.5, 7]) {
      const before = performance.now();
      yield* wait(time.sys_sleep(0, ms * 1_000_000));
      assert.ok(performance.now() - before >= ms);
    }
  });
});

// @decisions: D-2270
test("two fibers that never stop let the host's work through", async () => {
  const got = await value(function* () {
    let done = false;
    let switches = 0;
    setTimeout(() => {
      done = true;
    }, 5);
    const turn = fn(function* () {
      while (!done) {
        switches++;
        yield* wait(fiber.sys_yield_now());
      }
    });
    yield* scope(function* (s) {
      fiber.sys_spawn(s, turn);
      fiber.sys_spawn(s, turn);
    });
    return switches;
  });
  assert.ok(got > 100);
});

test("a kernel's late result after a cancellation goes nowhere", async () => {
  const log = [];
  const read = (late) => {
    const me = current();
    late.push(me);
    return park(() => log.push("aborted"), "io::read");
  };
  const got = await value(function* () {
    const late = [];
    const r = yield* timeout(1, () => wait(read(late)));
    assert.equal(r.t, 1);
    assert.equal(wake(late[0], "too late"), false);
    const me = current();
    queueMicrotask(() => wake(me, "in time"));
    return yield* wait(park());
  });
  assert.equal(got, "in time");
  assert.deepEqual(log, ["aborted"]);
});

test("a kernel may be woken before it has returned", async () => {
  const got = await value(function* () {
    const me = current();
    wake(me, 1);
    wake(me, 2);
    return yield* wait(park());
  });
  assert.equal(got, 1);
});

test("a promise gives its value, and a rejection is a panic", async () => {
  const got = await value(function* () {
    const v = yield* wait($await(Promise.resolve(5), "f", "m.cheby:3:1"));
    const r = yield* scope(function* () {
      yield* wait($await(Promise.reject(new Error("no route")), "get", "m.cheby:4:1"));
    });
    return [v, r.t, ...failure()];
  });
  assert.deepEqual(got, [5, 1, 0, "foreign function `get` failed: no route", "m.cheby:4:1"]);
});

test("a callback starts a fiber per call, and none after the end", async () => {
  const seen = [];
  let late;
  await value(function* () {
    const [tx, rx] = ends(0);
    const f = fn(function* (x, y) {
      yield* send(tx, [x, y]);
    });
    const back = $callback(f, [(n) => n + 1, null]);
    late = back;
    queueMicrotask(() => {
      assert.equal(back(1, "a"), undefined);
      back(2, "b");
    });
    seen.push((yield* receive(rx)).f0, (yield* receive(rx)).f0);
  });
  late(3, "c");
  await new Promise((r) => setTimeout(r, 2));
  assert.deepEqual(seen, [[2, "a"], [3, "b"]]);
});

test("the end of a run stops its fibers and gives up their waits", async () => {
  const log = [];
  await value(function* () {
    onEnd(() => log.push("end"));
    fiber.sys_spawn_detached(fn(function* () {
      log.push("started");
      current();
      yield* wait(park(() => log.push("given up"), "x"));
      log.push("not reached");
    }));
    yield* wait(fiber.sys_yield_now());
  });
  assert.deepEqual(log, ["started", "given up", "end"]);
});

test("a test's run that is cancelled unwinds", async () => {
  const log = [];
  setTimeout(() => cancelRun("why"), 2);
  const got = await startRun(
    fn(function* () {
      try {
        yield* sleep(10_000);
      } finally {
        log.push("unwound");
      }
    }),
    true,
  );
  assert.deepEqual([got.kind, got.report, log], ["cancelled", "why", ["unwound"]]);
});

// Full stacks (D-2277)

const deep = (n, f) => (n === 0 ? f() : deep(n - 1, f) + 1);

test("a full stack is a panic at any depth", { timeout: 60_000 }, async () => {
  // How deep this host goes.
  let most = 0;
  const probe = (n) => {
    most = n;
    probe(n + 1);
  };
  assert.throws(() => probe(0), RangeError);
  let failures = 0;
  let successes = 0;
  const got = await value(function* () {
    const [tx, rx] = ends(1_000_000);
    let sent = 0;
    for (let n = Math.floor(most / 4); n < most * 3; n += Math.max(1, Math.floor(most / 300))) {
      const r = yield* scope(() => {
        deep(n, () => {
          const s = selector.sys_add_receive(selector.sys_new(), rx, () => 0);
          const [a, b] = ends(0);
          channel.sys_send_now(tx, n);
          sent++;
          $drop(a);
          $drop(b);
          $drop(s);
          return 0;
        });
        return (function* () {})();
      });
      if (r.t === 0) {
        successes++;
      } else {
        failures++;
        assert.deepEqual(failure(), [0, "stack overflow", "<unknown location>"]);
      }
    }
    let received = 0;
    while (channel.sys_receive_now(rx).t === 0) received++;
    assert.ok(received === sent || received === sent + 1, `${received} of ${sent}`);
    return true;
  });
  assert.ok(got && failures > 0 && successes > 0, `${failures} ${successes}`);
});

// @decisions: D-2308
test("a scope near the end of the stack closes", { timeout: 60_000 }, async () => {
  const got = await value(function* () {
    let shift = 0;
    const recur = function* recur(n) {
      const body = function* (s) {
        if (n % 100 === 0) fiber.sys_spawn(s, fn(() => wait(fiber.sys_yield_now())));
        // Each shift meets the end of the stack somewhere else.
        yield* n === 0 ? pad(shift, () => recur(1)) : recur(n + 1);
      };
      const r = yield* n % 2 === 0 ? scope(body) : timeout(60_000, body);
      if (r.t === 1) {
        assert.deepEqual(failure(), [0, "stack overflow", "r.cheby:1:4"]);
        return 1;
      }
      return 0;
    };
    const pad = function* (n, f) {
      yield* n === 0 ? f() : pad(n - 1, f);
    };
    $positions(() => [[recur, "r.cheby:1:4"]]);
    for (; shift < 24; shift++) yield* recur(0);
    return self().scope === self().home && self().home.inner === null;
  });
  assert.equal(got, true);
});

// Context and streams

const key = (name) => ({ f0: 5n, f1: name, f2: "Int" });

test("bindings are inherited, hidden and restored", async () => {
  const a = key("a");
  const b = key("b");
  const got = await value(function* () {
    const out = [context.sys_get(a, 0)];
    const outer = context.sys_bind(a, 1);
    const captured = context.sys_capture();
    const r = yield* scope(function* (s) {
      context.sys_bind(b, 2);
      context.sys_bind({ ...a }, 3);
      const f = fiber.sys_spawn(s, () => [context.sys_get(a, 0), context.sys_get(b, 0)]);
      out.push(yield* join(f));
      fiber.sys_raise("x", "x:1:1");
    });
    out.push(r.t, context.sys_get(a, 0), context.sys_get(b, 0));
    context.sys_restore(outer);
    out.push(context.sys_get(a, 0));
    const before = context.sys_enter(captured);
    out.push(context.sys_get(a, 0));
    context.sys_leave(before);
    out.push(context.sys_get(a, 0));
    out.push(time.sys_monotonic_unless_provided(a).f1 >= 0);
    return out;
  });
  assert.deepEqual(got, [0, [3, 2], 1, 1, 0, 0, 1, 0, true]);
});

test("the derived states are native's", () => {
  // splitmix64's finalizer, whose first outputs are known: mix(GOLDEN) is the
  // first number of a splitmix64 that starts at 0.
  const golden = 0x9e37_79b9_7f4a_7c15n;
  const first = 0xe220_a839_7b1d_cdafn;
  const step = 0xd1b5_4a32_d192_ed03n;
  const state = (golden - step) & 0xffff_ffff_ffff_ffffn;
  assert.equal(derive(state, 1), first);
});

test("checkCancel throws only in a cancelled fiber", async () => {
  await value(function* () {
    checkCancel();
    const r = yield* timeout(-1, function* () {
      checkCancel();
    });
    assert.equal(r.t, 1);
  });
});

test("captured counts of closures", async () => {
  await value(function* () {
    const [tx, rx] = ends(0);
    const f = $fc(() => 1, [$dup(tx)]);
    assert.equal(f.h, 1);
    $drop(f);
    $drop(tx);
    assert.equal((yield* receive(rx)).t, 1);
  });
});
