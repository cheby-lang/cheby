# The scheduler's TLA+ model

`Scheduler.tla` models the protocol of the M:N scheduler in `crates/cheby_runtime`: parking and waking, the run queues and the idle protocol of the workers, the blocking pool, a timed scope's cancellation, the deadlock detector's survey, and the runtime's stop (D-2367, D-2614). TLC checks it on the scenarios of `SchedulerMC.tla`, one `.cfg` file per check, every night (D-2616). The constant `Fix` turns on H2's fix of D-1321's limits (D-2652 to D-2656). The code has its first part, no pins, since H3.1 (D-2697), and not yet the monitor's move or the pool without a cap.

Run every check, or the ones whose name contains a filter:

```sh
cargo xtask tla                     # all checks, 20 to 40 minutes on 3 cores
cargo xtask tla scheduler/limit     # the variants of D-1321's limits
cargo xtask tla scheduler/fix       # the same scenarios with H2's fix
cargo xtask tla --list              # the checks and what each expects
```

The command fetches `tla2tools.jar` at the pinned version into `target/tla`, checks its SHA-256, and needs `java` 11 or later. TLC's output for each check goes to `target/tla/scheduler-<check>.log`, with the counterexample when it finds one.

## The properties

D-2367 names three properties. The model states them as follows (D-2615).

| D-2367's property                                    | Stated as                                                                                              |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| No wake-up is lost                                   | `NoLostWake` (invariant), `WakeRuns` (liveness), `StopLeavesNothing` (invariant)                       |
| A deadlock is reported exactly when no fiber can act | `ReportSound` (invariant), `DeadlockReported` (liveness), `DeadlockStable` and `ReportFinal` (actions) |
| A cancellation reaches each fiber once               | `CancelOnce` (invariant), `CancelDelivered` (liveness), `WokenOnce` (invariant)                        |

`DeadlockedNow` is the ground truth the detector is judged against: the root has not ended, every fiber of the domain is parked in one of D-858's waits with its wait unsettled, or has ended, and no timer, pool job, walk or wake is pending. `Progress` says that the program ends or a deadlock is reported. It is what D-1321's limits break.

A stop that gave up on the pool (D-815) may leave a fiber runnable, and `WakeRuns`, `CancelDelivered` and `StopLeavesNothing` allow it. TLC finds the case: a completion makes its fiber runnable, the stop's two polls see no completion counted, since the count rises only after the wake, and the workers end before the fiber is queued. D-815 abandons every fiber still on the pool, and this one is abandoned with them.

## The checks

A check's first line says what TLC must find. The command fails when a pass check fails, and also when a mutation or a limit stops showing its counterexample (D-2617).

| Check                      | Expects                       | What it shows                                                                                              |
| -------------------------- | ----------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `cancel`                   | pass                          | A timed scope whose timer races a channel: every wake and cancellation lands once                          |
| `deadlock`                 | pass                          | A receiver that waits for ever is reported, never while a pool job is pending                              |
| `live`                     | pass                          | A program that ends is never reported                                                                      |
| `stop`                     | pass                          | A detached fiber on the pool at the stop is cancelled, then run to its end or given up on (D-815)          |
| `pool-two-threads`         | pass                          | `limit-pool-cap`'s jobs with two threads both run; of the temporal properties only `Progress`, for time    |
| `mutant-late-begin-park`   | violation `NoLostWake`        | Storing PARKING after the node is published loses the cancelling walk's wake                               |
| `mutant-timer-count-first` | violation `ReportSound`       | Lowering the timer count before the walk's wakes (D-860's order swapped) reports a deadlock that is none   |
| `mutant-leave-first`       | violation `StopLeavesNothing` | Counting a pool job done before its wake lets the stop end its workers before the woken fiber runs (D-815) |
| `mutant-no-notified`       | violation `Progress`          | A parker that forgets a wake made before it blocks leaves a worker asleep with work queued                 |
| `limit-pinned`             | violation `Progress`          | D-1321's first limit: a pinned fiber waits behind its blocked worker                                       |
| `limit-runnext`            | violation `Progress`          | The first limit without a pin: a fiber in the blocked worker's runnext slot waits too (D-2618)             |
| `limit-pool-cap`           | violation `Progress`          | D-1321's second limit: at the thread cap a job waits for a later job                                       |
| `limit-pool-refused`       | violation `Progress`          | The second limit after a refused thread: a job queues behind the running job that waits for it             |
| `fix-pinned`               | pass                          | `limit-pinned` with the fix: nothing pins Root, and the monitor moves it off the blocked worker            |
| `fix-runnext`              | pass                          | `limit-runnext` with the fix: the monitor moves the fiber in the blocked worker's runnext slot             |
| `fix-pool-cap`             | pass                          | `limit-pool-cap` with the fix: with no cap, b's job starts a thread of its own; only `Progress`, for time  |
| `fix-pool-refused`         | pass                          | `limit-pool-refused` with the fix: a refused job runs alone, inline; only `Progress`, for time             |

Every check but the four `fix-` ones sets `Fix = FALSE`, the protocol of the code before H3 (D-2656). Of their scenarios only `limit-pinned`'s takes a pin, so the others describe the code without pins as well (D-2697). Each scenario has two workers, the smallest runtime where a fiber can be stolen and can wait behind a blocked worker, and two or three fibers. The checks do not use symmetry, which TLC does not support for liveness.

## What D-1321's limits look like in the model

Both limits are counterexamples to `Progress`, and no detector report ends them: the program neither ends nor is reported, so it hangs. They are the inputs of H2.

- **First limit** (`limit-pinned`). Root is pinned by a kernel callback (D-687) and waits in a receive. Fiber x, on Root's worker, sends: the wake pushes Root to that worker's targeted queue (`Shared::push_targeted`), and x then blocks the worker in a call without `@blocking` that waits for what Root does next. The other worker parks, since the targeted queue is not its to take. No count is pending, but Root is runnable, so the detector's look fails and nothing is reported.
- **First limit, unpinned** (`limit-runnext`, D-2618). The same with no pin. The send's wake puts Root in the sender's runnext slot (`Shared::place_runnable` with `Where::Next`), which a send fills without notifying a parked worker when the slot was empty, and which no other worker steals. Only the blocking paths call `hand_off_before_blocking`, so a foreign call without `@blocking` or a write to a stalled standard stream strands the fiber in the slot, as with a pin. D-1321 names only pinned fibers.
- **Second limit** (`limit-pool-cap`, `limit-pool-refused`). Fiber a's job waits for an event that fiber b's later job makes. With one thread (the cap reached), b's job waits in the pool's queue behind a's, which waits for it. With room for two but a refused second thread while a's thread runs, b's job stays queued behind the running one (D-817 hands jobs back only when no thread runs). The pool count stays above zero, so the detector never reports.

## H2's fix

H2's session designs the fix (D-2652 to D-2655, [ADR-0113](../../adr/0113-no-pins-and-a-pool-without-a-cap.md)), and `Fix` models it (D-2656):

- **No pins** (D-2652). A kernel callback pins nothing, so `Pin` only marks where the callback starts, and every fiber is placed as an unpinned one.
- **The monitor's move** (D-2653). `MRetake` takes the fiber in the runnext slot of a worker that runs a fiber to the global queue, and wakes a parked worker if nobody searches. The code does it at a look 10 ms into the run; the model lets it happen at any step of the run, with weak fairness, which allows more behaviors than the code has.
- **A pool without a cap** (D-2654). A job that finds no idle thread starts one of its own and is handed to it. `PoolCap` is then only the room the model has for threads, and an assertion fails if a scenario needs more.
- **A refusal hands back one job** (D-2655). The refused job alone runs inline on its fiber's worker, after the hand-off, whatever other threads run.

With the fix, `limit-pinned` and `limit-runnext` end because another worker takes Root from the global queue, and the pool's two because b's job never waits behind a's. The limit checks keep `Fix = FALSE`, so they still reproduce the limits. When H3 has built the fix, the pass checks and the mutations take `Fix = TRUE` (D-2657).

## What each action models

| Action                                                            | Code                                                                                                            |
| ----------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| `Notify`                                                          | `Shared::notify_parked`, `Idle::worker_to_notify`                                                               |
| `PushTargeted`                                                    | `Shared::push_targeted`, `Idle::unpark_specific` (D-821)                                                        |
| `Place`                                                           | `Shared::place_runnable`, `Shared::place`, `Shared::schedule`                                                   |
| `WokenState`                                                      | `sched::wake`'s compare-and-swap                                                                                |
| `HandOff`                                                         | `Shared::hand_off_before_blocking`                                                                              |
| `WTop` (`Own`, `Steal`, `Resume`, `GoPark`, `StopEnd`)            | `Worker::run`, `find_runnable`, `run_fiber`, `Idle::transition_worker_to_parked`, `end_if_idle`                 |
| `WParkLoop`, `WParkWait`                                          | `Worker::park`, `Parker::park`, `Parker::park_condvar`                                                          |
| `WAfter`, `WAfter2`                                               | `run_fiber` after the switch: `fiber::release`, retire, `Worker::parked`                                        |
| `EntryCheck`                                                      | `cancel::check` (D-688)                                                                                         |
| `ChanStart`, `ChanPublish`, `ChanPark`, `ChanWoken`, `ChanUnlink` | `fiber_ops/channel.rs`: send and receive, `begin_park`, `cancel::publish`, `park`, `clear_wait`, `unpublish`    |
| `PoolStart`, `PoolSubmit`, `PoolStartThread`, `PoolPark`          | `blocking::run_blocking_in`, `on_pool`, `Pool::submit`, `Pool::start_thread` (D-814, D-816, D-817, D-857)       |
| `PoolResumed`, `PoolInline`, `PoolGiven`                          | the result after the wake (D-670), the jobs a refusal hands back (D-817), a call after the stop gave up (D-815) |
| `InlineWait`                                                      | a foreign call without `@blocking`, or a write to a stalled standard stream                                     |
| `RootClose`, `RootEnd`, `MemberLeave`, `DetachedEnd`              | `cheby_rt_scope_close`, `ScopeState::leave`, `close_root_base`                                                  |
| `TFire`, `TLock`, `TReach`, `TWake`, `TPush`, `TDec`              | `ScopeTimer::fire`, `cancel::reach`, `wake_won`, the timer count after `fire` (D-860)                           |
| `ThTake`, `ThExit`, `ThRun`, `ThWake`, `ThPush`, `ThRelease`      | a pool thread: `Completion::complete`, `blocking::wakes_nothing`, `PoolPending::release`, `blocking::leave`     |
| `MLook`, `MPass`, `MCount`, `MCollect`                            | `sched/deadlock.rs`: `look`, `survey`'s two passes, the counts, `collect`'s re-check                            |
| `MRetake`                                                         | with `Fix`, the monitor's move of D-2653 in `sched/monitor.rs`'s look at a worker                               |
| `HWait`, `HReach`, `HWake`, `HPush`, `HTeardown`                  | `Runtime::finish`, the teardown of the detached group (D-786, D-804)                                            |
| `HStop`, `HJoin`                                                  | `Runtime::stop`, `join_workers`, `blocking::poll_stop` (D-815)                                                  |

One step of the model is one atomic operation, one critical section of a lock, or a run of operations by one thread that no other thread can observe in between. Where the code orders two operations because a reader depends on the order, they are separate steps, and a mutation swaps them.

## What the model leaves out

- A halt that freezes fibers, and the stuck-group handling of the REPL.
- The poller and its sockets, `select` and shared wait headers, channel close, spawning during the run, `yield` and preemption, and every fiber operation that cannot park.
- A detached fiber's pool completion after its group ended (D-1065), `set_thread_count` and the retiring of worker slots.
- The monitor's gates and backoff, which only delay a survey, and the report's text (D-858).
- Memory orderings: every atomic is sequentially consistent here. The `loom` models check the orderings of the parts they cover (D-2367).
