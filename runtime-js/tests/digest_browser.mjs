// Prints digests as a browser makes them, for text.test.mjs. host.mjs takes a
// host without `getBuiltinModule` for a browser. It asks when it loads.

process.getBuiltinModule = undefined;

const bytes = await import("../../std/bytes.mjs");
const digest = await import("../../std/digest.mjs");
const { $u8 } = await import("../bytes.mjs");
const { startRun } = await import("../sched.mjs");
const { fn, wait } = await import("./fibers.mjs");

const show = (data) => {
  console.log(Array.from($u8(data), (byte) => byte.toString(16).padStart(2, "0")).join(""));
};

const data = bytes.from_string("hello, world");

const main = function* () {
  const inPieces = (hasher) => {
    const started = digest.sys_update(hasher, bytes.slice(data, 0, 5));
    return digest.sys_finish(digest.sys_update(started, bytes.slice(data, 5, 12)));
  };
  const key = bytes.from_string("key");
  for (const code of [1, 256, 384, 512]) {
    show(yield* wait(digest.sys_hash(code, data)));
    show(yield* wait(inPieces(digest.sys_new(code))));
    show(yield* wait(digest.sys_hmac(code, key, data)));
    show(yield* wait(inPieces(digest.sys_new_hmac(code, key))));
    show(yield* wait(digest.sys_hmac(code, bytes.new(), data)));
  }
};

const outcome = await startRun(fn(main));
if (outcome.kind !== "value") console.error(outcome);

const panicOf = () => {
  try {
    digest.sys_hash(256, data);
    return "no panic";
  } catch (error) {
    return error.message;
  }
};

// Outside a run, as when a constant is evaluated, nothing can wait (D-2459).
console.log(panicOf());

// A page that is neither from HTTPS nor from localhost has no `subtle`
// (D-2302).
Object.defineProperty(globalThis, "crypto", { value: {} });
console.log(panicOf());
