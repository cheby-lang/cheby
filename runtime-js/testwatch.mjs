// The watch of a test host (testhost.mjs), on a thread of its own: it ends the
// host when the `cheby` that started it is gone, however that ended. The main
// thread cannot do this, since a test that computes lets no timer run (D-185),
// and a host learns from its output that nobody reads it only when it writes.
// Every system can ask whether a process is there, and an inherited pipe
// would need a descriptor that Windows does not pass on.

const { parentPort, workerData } = globalThis.process.getBuiltinModule("worker_threads");
const { process } = globalThis;

/** How often the watch looks, in milliseconds. */
const EVERY = 500;

/** How long the host has to end by itself, which also ends its children. */
const GRACE = 1000;

const isGone = () => {
  try {
    process.kill(workerData, 0);
    return false;
  } catch (e) {
    return e.code === "ESRCH";
  }
};

const timer = setInterval(() => {
  if (!isGone()) return;
  clearInterval(timer);
  parentPort.postMessage(null);
  setTimeout(() => process.kill(process.pid, "SIGKILL"), GRACE);
}, EVERY);
