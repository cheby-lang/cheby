// Programs that io.test.mjs runs in a process of their own, with standard
// input, variables and a host of its choice. The first argument names one.

const { argv, env, stderr } = process;
const [name] = argv.splice(2, 1);
// Without `process` Node and Bun are taken for a browser.
if (env.CHEBY_TEST_BROWSER === "1") delete globalThis.process;

const { $bytes, $u8 } = await import("../bytes.mjs");
const { $print } = await import("../host.mjs");
const { $listOf, $listArray } = await import("../list.mjs");
const { $T2 } = await import("../rt.mjs");
const { finish, start: startProgram } = await import("../program.mjs");
const children = await import("./children.mjs");
const { fn, wait } = await import("./fibers.mjs");
const fiber = await import("../../std/fiber.mjs");
const file = await import("../../std/file.mjs");
const http = await import("../../std/http.mjs");
const io = await import("../../std/io.mjs");
const net = await import("../../std/net.mjs");

const within = (ms, g) => fiber.scope_run$s(true, 0, ms * 1_000_000, fn(g));
const show = ({ t, f0 }) => {
  if (t === 1) return `error ${f0.f0} ${f0.f1}`.trim();
  if (f0 === undefined) return "ok";
  if (f0.t === 1) return "end";
  return f0.t === 0 ? f0.f0 : f0;
};
const say = (x) => $print(x + "\n");
const line = function* () {
  return show(yield* wait(io.sys_read_line()));
};

const programs = {
  *lines() {
    for (let text = ""; text !== "end"; ) {
      text = yield* line();
      say(text);
    }
    say(yield* line());
  },
  *both() {
    const stdin = file.sys_std_stream(0);
    const some = show(yield* wait(file.sys_read_bytes(stdin, 3)));
    say(new TextDecoder().decode($u8(some)));
    say(yield* line());
    say(show(yield* wait(file.sys_read_line(stdin))));
    say(show(file.sys_write(stdin, "x")));
    say(show(file.sys_close(stdin)));
    say(show(yield* wait(file.sys_read_line(stdin))));
    say(yield* line());
  },
  *patience() {
    const { t } = yield* within(20, line);
    say(`cancelled ${t}`);
    say(yield* line());
    // The input stays open, and the program ends all the same.
    yield* within(20, line);
    return 4;
  },
  *shared() {
    say(yield* line());
    const options = { stdin: children.INHERIT, stdout: children.INHERIT };
    const child = yield* children.started("head", ["-n", "1"], options);
    yield* children.ending(child);
    say(yield* line());
  },
  *orphan() {
    const child = yield* children.started("sleep", ["100"]);
    say(child.process.pid);
  },
  *tls() {
    const [, , host, port] = argv;
    const { t, f0 } = yield* wait(net.sys_connect_tls(host, Number(port)));
    if (t === 1) return say(`error ${f0.f0}`);
    yield* wait(net.sys_write_bytes(f0, $bytes(new TextEncoder().encode("ping"))));
    let text = "";
    for (;;) {
      const got = show(yield* wait(net.sys_read_bytes(f0, 100)));
      if (typeof got === "string") return say(text + " " + got);
      text += new TextDecoder().decode($u8(got));
    }
  },
  *browser() {
    say(yield* line());
    say(show(io.sys_read_file("a")));
    say(show(io.sys_write_file("a", "")));
    say(show(file.sys_open("a", 0)));
    say(show(file.sys_info("a")));
    say(show(file.sys_rename("a\0", "b\0")));
    say(show(file.sys_create_temp_dir()));
    say(show(yield* wait(net.sys_listen("", 0))));
    say(show(yield* wait(net.sys_connect("", 0))));
    say(show(yield* children.start("")));
    // The standard streams as files are those of `std::io` (D-2305).
    say(show(yield* wait(file.sys_read_bytes(file.sys_std_stream(0), 1))));
    say(show(yield* wait(file.sys_write(file.sys_std_stream(1), "out\n"))));
    say(show(yield* wait(file.sys_write(file.sys_std_stream(2), "err\n"))));
  },
  *fetch() {
    globalThis.fetch = async (url, { method, headers, body, signal }) => {
      say(JSON.stringify([url, method, headers, body, signal.aborted]));
      if (url === "fail") throw new TypeError("no way");
      if (url === "slow") {
        await new Promise((resolve) => {
          signal.addEventListener("abort", resolve);
          setTimeout(resolve, 1000);
        });
        stderr.write(`aborted ${signal.aborted}`);
      }
      return new Response("body", { status: 201, headers: { "X-A": "b", "x-\x65": "\xc3\xa9" } });
    };
    const send = function* (url, body) {
      const headers = $listOf([new $T2("accept", "t\xe9")]);
      return (yield* wait(http.sys_fetch("POST", url, headers, body))).f0;
    };
    const { f0: status, f1: headers, f2: data } = show(yield* send("http://a/", "x"));
    const pairs = $listArray(headers).map(({ f0, f1 }) => [f0, f1]);
    say(JSON.stringify([status, pairs.filter(([n]) => n.startsWith("x-")), [...$u8(data)]]));
    say(show(yield* send("fail", "")));
    say((yield* within(10, () => send("slow", ""))).t);
  },
};

startProgram(fn(programs[name]), undefined, "app").then(finish);
