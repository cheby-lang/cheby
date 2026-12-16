---
status: accepted
date: 2026-12-16
log: D-2271
---

# A JS deadlock is reported when the host is idle

On native a program is deadlocked when no fiber is runnable, no timer is pending, no IO is in progress and the root fiber has not finished (D-724). On Node and Bun the runtime reports a deadlock when the host says that nothing more can happen: at `beforeExit`, with an empty event loop, while the root fiber has not finished. The report and the status 103 are native's. A browser never reports a deadlock.

Foreign code may hold a Cheby function as a callback, and the runtime cannot see whether it will ever call it. The host can: its event loop counts timers, sockets and the listeners of foreign code exactly. A page can always get another event, so a browser has no moment at which nothing can happen.

## Considered options

- The runtime's own count, as on native: one rule on every target, but a program that waits only for a foreign event would be ended as deadlocked, which is every browser program.
- The runtime's own count until a function was passed to foreign code: finds a deadlock of pure Cheby code at once, also in a browser, but one listener switches detection off for good, which is hard to explain.

## Consequences

- A stray foreign listener, such as a server that is still open, hides a real deadlock. The program hangs, as a Node program would.
- Under `cheby test --target js` the same rule finds a deadlocked test, whose root scope the host process then cancels (D-2262).
- A deadlock inside a case of a property is still found by the case itself, on every host (D-1838).
