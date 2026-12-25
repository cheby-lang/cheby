// Programs that program.test.mjs runs in a process of their own. The first
// argument names the one to run.

import { $at, $await, current, park, runScope, sleep, spawnDetached, wake } from "../sched.mjs";
import { $builtin, $exit, $print, $eprint, $writeOut } from "../host.mjs";
import { $positions } from "../report.mjs";
import { finish, start } from "../program.mjs";
import * as channel from "../../std/channel.mjs";
import * as env from "../../std/env.mjs";
import * as fiber from "../../std/fiber.mjs";
import * as selector from "../../std/selector.mjs";
import { $listToArray } from "../list.mjs";
import { fn, wait } from "./fibers.mjs";

const scope = (g) => runScope(false, 0, 0, fn(g));
const forever = () => new Promise(() => {});

function app$count(n) {
  return app$count(n + 1) + 1;
}

const programs = {
  *hello() {
    $print("hello\n");
    $print("unfinished");
  },
  *err() {
    $eprint("Error: no\n");
    return 1;
  },
  *panic() {
    $print("before");
    fiber.sys_raise("boom", "src/main.cheby:3:4");
  },
  *overflow() {
    $positions(() => [[app$count, "src/main.cheby:1:4"]]);
    app$count(0);
  },
  *detached() {
    spawnDetached(fn(function* () {
      $print("in a fiber");
      fiber.sys_raise("lost", "src/main.cheby:9:9");
    }));
    yield* wait(sleep(0, 3_000_000));
    $print("main goes on\n");
  },
  *deadlock() {
    $print("so far");
    const { f0: tx, f1: rx } = channel.new(0);
    spawnDetached(fn(() => wait(channel.receive(rx), "src/b.cheby:2:1")));
    $at.l = "src/a.cheby:1:1";
    yield* scope(function* (s) {
      const f = fiber.sys_spawn(s, fn(() => wait(selector.sys_wait(selector.sys_new()))));
      fiber.sys_spawn(s, fn(() => wait(channel.send(tx2, 1), "src/a.cheby:10:1")));
      fiber.sys_spawn(s, fn(() => wait(sleep(9_999_999_999, 0), "src/a.cheby:9:12")));
      fiber.sys_spawn(s, fn(() => wait(fiber.sys_join(f), "src/a.cheby:9:2")));
      yield* scope(() => (function* () {})());
    });
    return tx;
  },
  *finished() {
    const { f1: rx } = channel.new(0);
    spawnDetached(fn(() => wait(channel.receive(rx))));
    yield* wait(fiber.sys_yield_now());
    $print("done\n");
  },
  *listener() {
    $builtin("net").createServer().listen(0);
    $print("over\n");
    return 3;
  },
  *exit() {
    $print("last words");
    yield* scope(function* (s) {
      fiber.sys_spawn(s, fn(() => wait(sleep(100, 0))));
      $exit(7);
    });
  },
  *exit_high() {
    $exit(256);
  },
  *much() {
    const line = "x".repeat(99) + "\n";
    for (let i = 0; i < 20_000; i++) $print(line);
    $print("é".repeat(100_000) + "\nend");
  },
  *much_without_blocking() {
    // The host's own stream makes the pipe one that does not block.
    void process.stdout.writable;
    yield* programs.much();
  },
  *print_after_close() {
    for (let i = 0; i < 1000; i++) {
      $print("line\n");
      yield* wait(sleep(0, 1_000_000));
    }
    return 5;
  },
  *handled_close() {
    for (;;) {
      if ($writeOut("line") !== null) return 5;
      yield* wait(sleep(0, 1_000_000));
    }
  },
  *interrupted() {
    const r = yield* scope(function* (s) {
      fiber.sys_arm_interrupt(s);
      $print("ready\n");
      yield* wait(sleep(100, 0));
    });
    const { f0 } = fiber.take_failure();
    $print(`${r.t} ${f0}\n`);
    // The signal has its usual action again.
    yield* wait(sleep(100, 0));
  },
  *unnoticed() {
    const r = yield* scope(function* (s) {
      fiber.sys_arm_interrupt(s);
      const me = current();
      setTimeout(() => {
        // The wait is over when the signal comes, and nothing waits again.
        wake(me, 1);
        const signal = process.platform === "win32" ? "SIGINT" : "SIGTERM";
        process.emit(signal, signal);
      }, 1);
      return yield* wait(park());
    });
    $print(`ended ${r.f0}\n`);
    yield* wait(sleep(100, 0));
  },
  *environment() {
    const get = (name) => env.get(name).f0;
    $print(
      JSON.stringify([
        $listToArray(env.args()),
        get("CHEBY_TEST_A"),
        env.get("toString").t,
        env.get("").t,
        env.get("A=B").t,
        env.get("CHEBY_PROGRAM_NAME").t,
        env.program_name().replace(/.*[\\/]/, ""),
        env.sys_current_dir().f0 === process.cwd(),
      ]) + "\n",
    );
  },
  *broken() {
    null.field;
  },
  *promise() {
    yield* wait($await(forever(), "wait_for_it", "x"), "src/main.cheby:2:2");
  },
};

const { f0: tx2 } = channel.new(0);

const [name] = process.argv.splice(2, 1);
start(fn(programs[name]), undefined, "app").then(finish);
