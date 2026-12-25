---
status: accepted
date: 2026-12-20
log: D-2652
---

# No pinned fibers, and a blocking pool without a cap

D-1321 wrote down two ways in which a Cheby program hangs with nothing reported. A fiber pinned to a worker by a kernel callback waited while that worker was blocked in a call, with other workers idle, and H1's model found the same for a fiber in the worker's runnext slot (D-2618). And a call on the blocking pool could wait for ever for a later call that was queued behind it, at the pool's cap of 512 threads or after the system refused a thread.

Both come from a queue that only one busy party can empty. The fix takes those queues away instead of guarding them:

- A kernel callback pins nothing (D-2652). A kernel that calls a closure keeps nothing of its thread across the call, so its frames resume on any worker.
- The monitor, which already looks at each worker every 10 ms, moves the fiber in a blocked worker's runnext slot to the global queue (D-2653). Thieves already take from the worker's deque.
- The pool has no cap (D-2654). A job goes to an idle thread or starts its own, and never waits for a busy one.
- A refused thread hands back the one job that asked for it, which runs inline on its own fiber's worker (D-2655). No worker runs another fiber's job.

`docs/models/scheduler` checks the fix: the four scenarios that reproduce the limits pass with it (D-2656).

## Considered options

- Keep pins, as Go's `LockOSThread` does: a worker whose pinned fiber parks runs nothing else, and a new thread takes its place. A thread for every fiber parked inside a callback, hidden behind a `map::upsert`.
- Notify a parked worker for every fiber put in a runnext slot, and let thieves take the slot, as Go does. A wake on every hand-off of a ping-pong.
- Start a worker in place of a blocked one, as Go and Tokio do. The threads that run fibers then pass the thread count, and the new thread can be refused too.
- Keep a cap, larger, or with inline work past it. Any cap has a program that waits at it, and inline work turns the wait into blocked workers.

## Consequences

- The kernels that call closures, and every new one, follow D-686's rule for their own frames, and the migration stress mode checks them under TSan. The targeted queue serves that mode alone.
- A program with many blocking calls in flight holds as many threads, each with 2 MiB of address space reserved, until 10 s after the burst.
- A call that blocks a worker holds that worker until it returns, and with every worker held so no fiber runs. That is the contract of a foreign function without `@blocking` (D-042) and of a stalled standard output (D-684), not a limit of the scheduler.
- When the system refuses threads, refused jobs block their own workers. A system that refuses every thread while every worker is blocked so stops the program.
- §10.9 and §12.7 lose D-1321's limits when H3 builds the fix (D-2657).
