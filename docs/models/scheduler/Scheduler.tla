------------------------------ MODULE Scheduler ------------------------------
(***************************************************************************)
(* The protocol of the M:N scheduler of crates/cheby_runtime (D-2367):     *)
(* parking and waking, the run queues and the idle protocol of the         *)
(* workers, the blocking pool, a timed scope's cancellation, the deadlock  *)
(* detector's two-pass survey, and the runtime's stop.                     *)
(*                                                                         *)
(* README.md beside this file maps each action to the Rust function it     *)
(* models, and says what the model leaves out (D-2614). SchedulerMC.tla    *)
(* holds the scenarios, and each .cfg file checks one of them (D-2617).    *)
(*                                                                         *)
(* Granularity: one step of the model is one atomic operation of the code, *)
(* or one critical section of a lock, or a run of operations by one thread *)
(* that touch nothing another thread can observe in between. Where the     *)
(* code orders two operations because a reader depends on the order (a    *)
(* count that falls after a wake, a state stored before a node is          *)
(* published), they are separate steps, and a mutation swaps them.         *)
(*                                                                         *)
(* The constant Fix turns on H2's fix of D-1321's limits (D-2652 to        *)
(* D-2656): no pins, the monitor's move of a blocked worker's runnext      *)
(* fiber, and a pool without a cap. With it the model is the code; without *)
(* it, the protocol before the fix, which the limit checks keep.           *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Workers,    \* the worker slots, e.g. {1, 2}
    Fibers,     \* every fiber of the one domain that is judged (D-857)
    Root,       \* the root fiber: main, which owns the scope S
    Scoped,     \* the members of S, spawned by Root before it starts
    Detached,   \* detached fibers of Root's group (D-799)
    Prog,       \* [Fibers -> Seq(Op)]: what each fiber does
    Order,      \* the fibers as a sequence: the survey's walk order
    Cap,        \* the channel's capacity
    PoolCap,    \* the model's room for pool threads; without Fix, their cap
    MayRefuse,  \* whether the system may refuse a pool thread (D-2655)
    Timed,      \* whether S is a fiber::timeout scope with a timer (D-671)
    Mutation,   \* "none", or a reordering that must break a property
    Fix         \* whether the protocol is H2's fix of D-1321's limits (D-2656)

ASSUME Root \in Fibers /\ Scoped \subseteq Fibers /\ Detached \subseteq Fibers
ASSUME Root \notin Scoped \cup Detached /\ Scoped \cap Detached = {}
ASSUME Fibers = {Root} \cup Scoped \cup Detached
ASSUME Cap \in Nat /\ PoolCap \in Nat \ {0}
ASSUME Fix \in BOOLEAN

None == "none"
NoWorker == 0   \* "not on a worker": workers are numbered from 1
NoPoll == 0     \* the stop has not polled the pool; else its completions + 1
NW == Cardinality(Workers)
Threads == 1..PoolCap

\* The operations a fiber's program is made of.
Send == [op |-> "send"]                       \* channel::send
Recv == [op |-> "recv"]                       \* channel::receive
Pool(k, e) == [op |-> "pool", kind |-> k, ev |-> e]  \* run_blocking: a job
Inline(e) == [op |-> "inline", ev |-> e]      \* blocks its worker until e
Signal(e) == [op |-> "signal", ev |-> e]      \* makes e happen
Pin == [op |-> "pin"]                         \* enter_callback (D-687)
Unpin == [op |-> "unpin"]                     \* leave_callback

\* A job's kind: "plain" returns, "wait" returns once its event happened,
\* and "signal" makes its event happen and returns.

VARIABLES
    fib,    \* [Fibers -> record]: FiberSched, the fiber lock and the program
    ch,     \* the channel: its lock, buffer and two wait queues (Chan)
    sc,     \* the scope S (ScopeState)
    tm,     \* S's timer and the walk its firing runs (ScopeTimer, timer.rs)
    q,      \* the run queues: injector, runnext, local deques, targeted
    idl,    \* the idle protocol (sched/idle.rs)
    wk,     \* [Workers -> record]: each worker loop and its parker
    pool,   \* the blocking pool (pool/mod.rs) and its threads
    cnt,    \* the domain's pending counts and the pool's stop counters
    evs,    \* the events that happened (what Inline and "wait" jobs need)
    mon,    \* the deadlock detector (sched/deadlock.rs)
    host    \* the host: Runtime::shutdown's teardown and stop

vars == <<fib, ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

-----------------------------------------------------------------------------
(* Helpers *)

CountIn(s, f) == Len(SelectSeq(s, LAMBDA x : x = f))
Remove(s, f) == SelectSeq(s, LAMBDA x : x # f)
Op(f) == Prog[f][fib[f].pc]
Done(f) == fib[f].pc > Len(Prog[f])
Pick1(S) == CHOOSE x \in S : TRUE

\* Shared::notify_parked with Idle::worker_to_notify: wakes one parked
\* worker if nobody searches, counting it unparked and searching. Returns the
\* new idle state and workers.
Notify(I, K) ==
    IF I.nsearch = 0 /\ I.nunparked < NW /\ I.sleepers # {}
    THEN LET w == Pick1(I.sleepers)
         IN [idl |-> [I EXCEPT !.sleepers = @ \ {w}, !.nunparked = @ + 1,
                               !.nsearch = @ + 1],
             wk |-> [K EXCEPT ![w].parker = "notified"]]
    ELSE [idl |-> I, wk |-> K]

\* Shared::push_targeted: a pinned fiber goes to its worker's targeted queue,
\* and wakes that worker if it is parked (Idle::unpark_specific). On a
\* worker that ended at a stop it is left alone and counted (D-821).
PushTargeted(f, w, Q, I, K, H) ==
    IF K[w].pc = "ended"
    THEN [q |-> Q, idl |-> I, wk |-> K, host |-> [H EXCEPT !.left = @ + 1]]
    ELSE IF w \in I.sleepers
         THEN [q |-> [Q EXCEPT !.tgt[w] = Append(@, f)],
               idl |-> [I EXCEPT !.sleepers = @ \ {w}, !.nunparked = @ + 1,
                                 !.nsearch = @ + 1],
               wk |-> [K EXCEPT ![w].parker = "notified"], host |-> H]
         ELSE [q |-> [Q EXCEPT !.tgt[w] = Append(@, f)], idl |-> I, wk |-> K,
               host |-> H]

\* Shared::place_runnable and Shared::place: where a runnable fiber goes.
\* from is the worker the calling thread is, or NoWorker (a pool thread, the
\* timer's walk, the host). where is "next", "local" or "global".
Place(f, pin, last, from, where, Q, I, K, H) ==
    IF pin THEN PushTargeted(f, last, Q, I, K, H)
    ELSE IF where = "next" /\ from # NoWorker
    THEN IF Q.next[from] = None
         THEN [q |-> [Q EXCEPT !.next[from] = f], idl |-> I, wk |-> K, host |-> H]
         ELSE LET n == Notify(I, K)
              IN [q |-> [Q EXCEPT !.next[from] = f,
                                  !.loc[from] = Append(@, Q.next[from])],
                  idl |-> n.idl, wk |-> n.wk, host |-> H]
    ELSE IF where = "local" /\ from # NoWorker
    THEN LET n == Notify(I, K)
         IN [q |-> [Q EXCEPT !.loc[from] = Append(@, f)], idl |-> n.idl,
             wk |-> n.wk, host |-> H]
    ELSE LET n == Notify(I, K)
         IN [q |-> [Q EXCEPT !.inj = Append(@, f)], idl |-> n.idl, wk |-> n.wk,
             host |-> H]

\* Applies a Place result.
Placed(r) == q' = r.q /\ idl' = r.idl /\ wk' = r.wk /\ host' = r.host

\* sched::wake's compare-and-swap: PARKED -> RUNNABLE (the caller then
\* places it), PARKING -> PARKING_WOKEN (its worker places it), anything
\* else: nothing.
WokenState(s) ==
    CASE s = "parked" -> "runnable"
      [] s = "parking" -> "parking_woken"
      [] OTHER -> s

\* hand_off_before_blocking: the runnext fiber goes to the injector, and a
\* parked worker is woken if the worker held a fiber another could take.
HandOff(w, Q, I, K) ==
    LET nx == Q.next[w]
        Q1 == IF nx = None THEN Q
              ELSE [Q EXCEPT !.inj = Append(@, nx), !.next[w] = None]
        n == IF nx # None \/ Q.loc[w] # <<>> THEN Notify(I, K)
             ELSE [idl |-> I, wk |-> K]
    IN [q |-> Q1, idl |-> n.idl, wk |-> n.wk]

\* WaitQueue::pop_settled: pops nodes from the front, each one it looks at,
\* and settles the first one still waiting; a node the walk won is skipped.
RECURSIVE PopSettled(_)
PopSettled(s) ==
    IF s = <<>> THEN [rest |-> <<>>, f |-> None]
    ELSE IF fib[Head(s)].node = "waiting" THEN [rest |-> Tail(s), f |-> Head(s)]
    ELSE PopSettled(Tail(s))

\* Whether the survey's walk reaches f: a member until it left S, Root and a
\* detached fiber until their base scope ended.
Present(f) == IF f \in Scoped THEN f \in sc.members ELSE ~fib[f].base

\* blocking::holds_stop.
HoldsStop == cnt.waiting > 0 /\ ~cnt.givenUp

\* blocking::wakes_nothing.
WakesNothing == host.halted \/ cnt.givenUp

\* Shared::work_pending.
WorkPending == q.inj # <<>> \/ \E v \in Workers : q.loc[v] # <<>>

JobReady(j) == j.kind # "wait" \/ j.ev \in evs
JobEvents(j) == IF j.kind = "signal" THEN evs \cup {j.ev} ELSE evs

\* The fiber record after a cancellation is delivered: it unwinds to its
\* end (cancel::check's Err, raise_cancel), skipping what its program has
\* left; for Root that is the close of S.
Unwound(r, f) ==
    [r EXCEPT !.deliv = @ + 1, !.pc = Len(Prog[f]) + 1, !.step = "start"]

\* The next operation of the program.
Next1(r) == [r EXCEPT !.pc = @ + 1, !.step = "start"]

-----------------------------------------------------------------------------
Init ==
    /\ fib = [f \in Fibers |->
                [state |-> "runnable", pc |-> 1, step |-> "start",
                 wk |-> Pick1(Workers), pin |-> FALSE, mark |-> FALSE,
                 seen |-> FALSE, site |-> FALSE, tgt |-> FALSE, pub |-> FALSE,
                 node |-> "none", deliv |-> 0, jobs |-> <<>>, base |-> FALSE]]
    /\ ch = [lock |-> None, buf |-> 0, recvq |-> <<>>, sendq |-> <<>>]
    /\ sc = [members |-> Scoped, waiter |-> FALSE, ended |-> FALSE,
             lock |-> None]
    /\ tm = [st |-> IF Timed THEN "armed" ELSE "off", pc |-> "idle",
             reach |-> {}, won |-> {}, pushf |-> None]
    /\ q = [inj |-> Order, next |-> [w \in Workers |-> None],
            loc |-> [w \in Workers |-> <<>>], tgt |-> [w \in Workers |-> <<>>]]
    /\ idl = [nsearch |-> 0, nunparked |-> NW, sleepers |-> {}]
    /\ wk = [w \in Workers |->
               [pc |-> "top", fib |-> None, act |-> None, search |-> FALSE,
                parker |-> "empty", looked |-> FALSE]]
    /\ pool = [q |-> <<>>, thread |-> [t \in Threads |-> "off"],
               job |-> [t \in Threads |-> None], threads |-> 0]
    /\ cnt = [timers |-> IF Timed THEN 1 ELSE 0, pool |-> 0, waiting |-> 0,
              done |-> 0, givenUp |-> FALSE]
    /\ evs = {}
    /\ mon = [pc |-> "idle", cur |-> <<>>, list |-> <<>>, first |-> <<>>,
              reported |-> FALSE]
    /\ host = [pc |-> "wait", reach |-> {}, won |-> {}, pushf |-> None,
               stopping |-> FALSE, poll |-> NoPoll, stuck |-> 0, halted |-> FALSE,
               left |-> 0]

-----------------------------------------------------------------------------
(***************************************************************************)
(* Workers: Worker::run, find_runnable, run_fiber, parked, retire, park.   *)
(***************************************************************************)

\* find_runnable's own part: the targeted queue, the runnext slot, the
\* local deque, the injector.
Own(w) ==
    IF q.tgt[w] # <<>> THEN [f |-> Head(q.tgt[w]), q |-> [q EXCEPT !.tgt[w] = Tail(@)]]
    ELSE IF q.next[w] # None THEN [f |-> q.next[w], q |-> [q EXCEPT !.next[w] = None]]
    ELSE IF q.loc[w] # <<>> THEN [f |-> Head(q.loc[w]), q |-> [q EXCEPT !.loc[w] = Tail(@)]]
    ELSE IF q.inj # <<>> THEN [f |-> Head(q.inj), q |-> [q EXCEPT !.inj = Tail(@)]]
    ELSE [f |-> None, q |-> q]

\* find_runnable's search: another worker's deque.
Steal(w) ==
    IF \E v \in Workers \ {w} : q.loc[v] # <<>>
    THEN LET v == CHOOSE v \in Workers \ {w} : q.loc[v] # <<>>
         IN [f |-> Head(q.loc[v]), q |-> [q EXCEPT !.loc[v] = Tail(@)]]
    ELSE [f |-> None, q |-> q]

\* run_fiber: RUNNING, and one more resume (count_resume), which the model
\* keeps as the survey's mark of a fiber read in pass 1 (seen): equal resume
\* counts in two passes mean no resume between them. The worker is recorded
\* only when it matters, for a pinned fiber (Pin). A worker that
\* found the fiber while searching stops searching, and the last searcher
\* notifies (transition_worker_from_searching).
Resume(w, f, Q, I, searching) ==
    LET I1 == IF searching THEN [I EXCEPT !.nsearch = @ - 1] ELSE I
        K1 == [wk EXCEPT ![w].pc = "run", ![w].fib = f, ![w].search = FALSE]
        n == IF searching /\ I.nsearch = 1 THEN Notify(I1, K1)
             ELSE [idl |-> I1, wk |-> K1]
    IN /\ fib' = [fib EXCEPT ![f].state = "running", ![f].seen = FALSE]
       /\ q' = Q /\ idl' = n.idl /\ wk' = n.wk

\* Idle::transition_worker_to_parked; the last searcher re-checks the queues.
GoPark(w, searching, I) ==
    LET last == searching /\ I.nsearch = 1
        I1 == [I EXCEPT !.nunparked = @ - 1,
                        !.nsearch = IF searching THEN @ - 1 ELSE @,
                        !.sleepers = @ \cup {w}]
        K1 == [wk EXCEPT ![w].pc = "parkloop", ![w].search = FALSE]
        n == IF last /\ WorkPending THEN Notify(I1, K1) ELSE [idl |-> I1, wk |-> K1]
    IN /\ idl' = n.idl /\ wk' = n.wk
       /\ UNCHANGED <<fib, ch, sc, tm, q, pool, cnt, evs, mon, host>>

\* Worker::run's end at a stop: it waits while a fiber waits on the pool
\* (holds_stop), looks once more, then ends with its targeted queue empty
\* (end_if_idle).
StopEnd(w, I, searching) ==
    /\ idl' = I
    /\ IF HoldsStop
       THEN wk' = [wk EXCEPT ![w].looked = FALSE, ![w].search = searching]
       ELSE IF ~wk[w].looked
       THEN wk' = [wk EXCEPT ![w].looked = TRUE, ![w].search = searching]
       ELSE wk' = [wk EXCEPT ![w].pc = "ended", ![w].search = searching]
    /\ UNCHANGED <<fib, ch, sc, tm, q, pool, cnt, evs, mon, host>>

WTop(w) ==
    /\ wk[w].pc = "top"
    /\ IF host.halted
       THEN /\ wk' = [wk EXCEPT ![w].pc = "ended"]
            /\ UNCHANGED <<fib, ch, sc, tm, q, idl, pool, cnt, evs, mon, host>>
       ELSE LET o == Own(w) IN
            IF o.f # None
            THEN Resume(w, o.f, o.q, idl, wk[w].search) /\ UNCHANGED <<ch, sc, tm, pool, cnt, evs, mon, host>>
            ELSE LET may == wk[w].search \/ 2 * idl.nsearch < NW
                     I1 == IF may /\ ~wk[w].search THEN [idl EXCEPT !.nsearch = @ + 1] ELSE idl
                     s == IF may THEN Steal(w) ELSE [f |-> None, q |-> q]
                 IN IF s.f # None
                    THEN Resume(w, s.f, s.q, I1, TRUE) /\ UNCHANGED <<ch, sc, tm, pool, cnt, evs, mon, host>>
                    ELSE IF host.stopping
                    THEN StopEnd(w, I1, may)
                    ELSE GoPark(w, may, I1)

\* Where a worker goes once its parker returned (Worker::park).
AfterPark(w) == IF w \notin idl.sleepers THEN "top" ELSE "parkloop"

\* Worker::park's loop, and Parker::park.
WParkLoop(w) ==
    /\ wk[w].pc = "parkloop"
    /\ IF q.tgt[w] # <<>> \/ host.stopping
       THEN IF w \in idl.sleepers
            THEN /\ idl' = [idl EXCEPT !.sleepers = @ \ {w}, !.nunparked = @ + 1]
                 /\ wk' = [wk EXCEPT ![w].pc = "top", ![w].search = FALSE]
            ELSE /\ wk' = [wk EXCEPT ![w].pc = "top", ![w].search = TRUE]
                 /\ UNCHANGED idl
       ELSE /\ IF wk[w].parker = "notified" /\ Mutation # "no_notified"
               THEN wk' = [wk EXCEPT ![w].parker = "empty", ![w].pc = AfterPark(w),
                                     ![w].search = w \notin idl.sleepers]
               ELSE wk' = [wk EXCEPT ![w].parker = "parked", ![w].pc = "parkwait"]
            /\ UNCHANGED idl
    /\ UNCHANGED <<fib, ch, sc, tm, q, pool, cnt, evs, mon, host>>

\* Parker::park_condvar's wait: returns once notified. Then, in the same
\* step, Worker::park's look at the parked list: a worker that a notifier
\* took out of it searches; one still listed parks again.
WParkWait(w) ==
    /\ wk[w].pc = "parkwait"
    /\ wk[w].parker = "notified"
    /\ wk' = [wk EXCEPT ![w].parker = "empty", ![w].pc = AfterPark(w),
                        ![w].search = w \notin idl.sleepers]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, pool, cnt, evs, mon, host>>

\* run_fiber after the switch back: releases the lock the fiber parked with
\* (fiber::release), or retires a fiber that exited.
WAfter(w) ==
    /\ wk[w].pc = "after"
    /\ LET f == wk[w].fib IN
       IF wk[w].act = "exit"
       THEN /\ fib' = [fib EXCEPT ![f].state = "done"]
            /\ wk' = [wk EXCEPT ![w].pc = "top", ![w].fib = None]
            /\ UNCHANGED <<ch, sc>>
       ELSE /\ ch' = IF ch.lock = f THEN [ch EXCEPT !.lock = None] ELSE ch
            /\ sc' = IF sc.lock = f THEN [sc EXCEPT !.lock = None] ELSE sc
            /\ wk' = [wk EXCEPT ![w].pc = "after2"]
            /\ UNCHANGED fib
    /\ UNCHANGED <<tm, q, idl, pool, cnt, evs, mon, host>>

\* Worker::parked: PARKING -> PARKED, or a fiber found PARKING_WOKEN is
\* placed on this worker's deque.
WAfter2(w) ==
    /\ wk[w].pc = "after2"
    /\ LET f == wk[w].fib
           K1 == [wk EXCEPT ![w].pc = "top", ![w].fib = None]
       IN IF fib[f].state = "parking"
          THEN /\ fib' = [fib EXCEPT ![f].state = "parked"]
               /\ wk' = K1
               /\ UNCHANGED <<q, idl, host>>
          ELSE /\ Assert(fib[f].state = "parking_woken", "a parking fiber in another state")
               /\ fib' = [fib EXCEPT ![f].state = "runnable"]
               /\ Placed(Place(f, fib[f].pin, w, w, "local", q, idl, K1, host))
    /\ UNCHANGED <<ch, sc, tm, pool, cnt, evs, mon>>

\* D-2653, with the fix: the monitor's look at a worker that has run one
\* fiber since its previous look, with another fiber waiting (D-737), also
\* moves the fiber in that worker's runnext slot to the global queue, and
\* wakes a parked worker if nobody searches (the monitor's rescue), so a
\* worker blocked in a call does not hold it. Time is not modelled: the look
\* may come at any step of a run, which allows more than the code's 10 ms
\* and leaves every property that holds here to hold there. The monitor
\* ends when a stop begins.
MRetake(w) ==
    /\ Fix
    /\ ~host.stopping
    /\ wk[w].pc = "run"
    /\ q.next[w] # None
    /\ Placed(Place(q.next[w], FALSE, w, NoWorker, "global",
                    [q EXCEPT !.next[w] = None], idl, wk, host))
    /\ UNCHANGED <<fib, ch, sc, tm, pool, cnt, evs, mon>>

-----------------------------------------------------------------------------
(***************************************************************************)
(* Fibers: the kernels a fiber runs on its worker.                         *)
(***************************************************************************)

\* park: the fiber switches to its worker with an action.
Switch(w, act) == wk' = [wk EXCEPT ![w].pc = "after", ![w].act = act]

\* The entry check (cancel::check, D-688): a fiber with a target unwinds.
EntryCheck(f, w) ==
    /\ fib[f].tgt
    /\ fib' = [fib EXCEPT ![f] = Unwound(@, f)]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* channel::receive and channel::send, the start: under the channel's lock,
\* take what is ready, or begin_park, note_wait and link the node.
ChanStart(f, w) ==
    /\ ch.lock = None
    /\ LET isRecv == Op(f).op = "recv"
           peer == IF isRecv THEN PopSettled(ch.sendq) ELSE PopSettled(ch.recvq)
       IN
       IF isRecv /\ ch.buf > 0
       THEN \* Ready::Value: the buffer refills from the first waiting sender,
            \* which is woken once the lock is released (wake_released).
            LET g == peer.f
                F1 == [fib EXCEPT ![f] = Next1(@)]
            IN IF g = None
               THEN /\ ch' = [ch EXCEPT !.buf = @ - 1, !.sendq = peer.rest]
                    /\ fib' = F1
                    /\ UNCHANGED <<q, idl, wk, host>>
               ELSE /\ ch' = [ch EXCEPT !.sendq = peer.rest]
                    /\ fib' = [F1 EXCEPT ![g].node = "claimed",
                                         ![g].state = WokenState(@)]
                    /\ IF fib[g].state = "parked"
                       THEN Placed(Place(g, fib[g].pin, fib[g].wk, w, "local", q, idl, wk, host))
                       ELSE UNCHANGED <<q, idl, wk, host>>
       ELSE IF peer.f # None
       THEN \* A waiter on the other side is settled under the lock, then
            \* woken (wake_settled; a sender's receiver takes runnext).
            LET g == peer.f
                where == IF isRecv THEN "local" ELSE "next"
            IN /\ ch' = IF isRecv THEN [ch EXCEPT !.sendq = peer.rest]
                        ELSE [ch EXCEPT !.recvq = peer.rest]
               /\ fib' = [fib EXCEPT ![f] = Next1(@), ![g].node = "claimed",
                                     ![g].state = WokenState(@)]
               /\ IF fib[g].state = "parked"
                  THEN Placed(Place(g, fib[g].pin, fib[g].wk, w, where, q, idl, wk, host))
                  ELSE UNCHANGED <<q, idl, wk, host>>
       ELSE IF ~isRecv /\ ch.buf < Cap
       THEN /\ ch' = [ch EXCEPT !.buf = @ + 1, !.recvq = peer.rest]
            /\ fib' = [fib EXCEPT ![f] = Next1(@)]
            /\ UNCHANGED <<q, idl, wk, host>>
       ELSE \* begin_park, then link the node (D-670, survey-u5 hazard 1).
            /\ ch' = IF isRecv THEN [ch EXCEPT !.lock = f, !.recvq = Append(@, f), !.sendq = peer.rest]
                     ELSE [ch EXCEPT !.lock = f, !.sendq = Append(@, f), !.recvq = peer.rest]
            /\ fib' = [fib EXCEPT
                         ![f].state = IF Mutation = "late_begin_park" THEN @ ELSE "parking",
                         ![f].site = TRUE, ![f].node = "waiting", ![f].step = "w_publish"]
            /\ UNCHANGED <<q, idl, wk, host>>
    /\ UNCHANGED <<sc, tm, pool, cnt, evs, mon>>

\* cancel::publish, under the fiber lock: refuses if a target is set, and
\* the waiter unlinks its node, cancel_park stores RUNNING back, it raises.
ChanPublish(f, w) ==
    /\ fib[f].step = "w_publish"
    /\ IF fib[f].tgt
       THEN /\ ch' = [ch EXCEPT !.lock = None, !.recvq = Remove(@, f),
                                !.sendq = Remove(@, f)]
            /\ fib' = [fib EXCEPT ![f] = Unwound([@ EXCEPT !.state = "running",
                                  !.site = FALSE, !.node = "none"], f)]
       ELSE /\ fib' = [fib EXCEPT ![f].pub = TRUE, ![f].step = "w_park"]
            /\ UNCHANGED ch
    /\ UNCHANGED <<sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* park(AfterSwitch::Park(lock)): RUNNING -> PARKING unless begin_park did
\* it, then the switch; the worker releases the channel's lock.
ChanPark(f, w) ==
    /\ fib[f].step = "w_park"
    /\ fib' = [fib EXCEPT ![f].state = IF @ = "running" THEN "parking" ELSE @,
                          ![f].step = "w_woken"]
    /\ Switch(w, "park")
    /\ UNCHANGED <<ch, sc, tm, q, idl, pool, cnt, evs, mon, host>>

\* Resumed: clear_wait, cancel::unpublish, then the node's state.
ChanWoken(f, w) ==
    /\ fib[f].step = "w_woken"
    /\ Assert(fib[f].node \in {"claimed", "cancelled"}, "a waiter woke while still waiting")
    /\ fib' = IF fib[f].node = "claimed"
              THEN [fib EXCEPT ![f] = Next1([@ EXCEPT !.site = FALSE, !.pub = FALSE,
                                             !.node = "none"])]
              ELSE [fib EXCEPT ![f].site = FALSE, ![f].pub = FALSE, ![f].step = "w_unlink"]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* A cancelled waiter unlinks its node under the channel's lock if a waker
\* has not popped it, and raises.
ChanUnlink(f, w) ==
    /\ fib[f].step = "w_unlink"
    /\ ch.lock = None
    /\ ch' = [ch EXCEPT !.recvq = Remove(@, f), !.sendq = Remove(@, f)]
    /\ fib' = [fib EXCEPT ![f] = Unwound([@ EXCEPT !.node = "none"], f)]
    /\ UNCHANGED <<sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* blocking::run_blocking_in and on_pool: the entry check (D-816), enter,
\* the pending token (D-857), begin_park, then D-786's mark (D-814). After a
\* stop gave up on the pool the call runs inline (D-815).
PoolStart(f, w) ==
    /\ IF cnt.givenUp
       THEN /\ fib' = [fib EXCEPT ![f].mark = TRUE, ![f].step = "p_given"]
            /\ LET h == HandOff(w, q, idl, wk) IN q' = h.q /\ idl' = h.idl /\ wk' = h.wk
            /\ UNCHANGED cnt
       ELSE /\ cnt' = [cnt EXCEPT !.waiting = @ + 1, !.pool = @ + 1]
            /\ fib' = [fib EXCEPT ![f].state = "parking", ![f].mark = TRUE,
                                  ![f].step = "p_submit"]
            /\ UNCHANGED <<q, idl, wk>>
    /\ UNCHANGED <<ch, sc, tm, pool, evs, mon, host>>

\* Pool::submit, under the pool's lock. With the fix pool.q holds the jobs in
\* the seats of idle threads: never more than there are such threads (D-3200).
PoolSubmit(f, w) ==
    /\ fib[f].step = "p_submit"
    /\ LET j == [fib |-> f, kind |-> Op(f).kind, ev |-> Op(f).ev]
           Q1 == Append(pool.q, j)
           idle == Cardinality({t \in Threads : pool.thread[t] = "idle"})
       IN IF Len(Q1) <= idle \/ (~Fix /\ pool.threads >= PoolCap)
          THEN /\ pool' = [pool EXCEPT !.q = Q1]
               /\ fib' = [fib EXCEPT ![f].step = "p_park"]
          ELSE IF Fix
          THEN \* D-2654: no cap, and a job that finds no idle thread starts
               \* one of its own, which it is handed to, never queued for.
               \* PoolCap is only the room the model has for threads.
               /\ Assert(pool.threads < PoolCap, "the model has no room for another pool thread")
               /\ pool' = [pool EXCEPT !.threads = @ + 1]
               /\ fib' = [fib EXCEPT ![f].step = "p_start", ![f].jobs = <<j>>]
          ELSE /\ pool' = [pool EXCEPT !.q = Q1, !.threads = @ + 1]
               /\ fib' = [fib EXCEPT ![f].step = "p_start"]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, cnt, evs, mon, host>>

\* Pool::start_thread, outside the lock: a thread starts, or the system
\* refuses it. With the fix the new thread starts with the job, and a refusal
\* hands that job back alone, whatever else runs (D-2655): cancel_park stores
\* RUNNING, hand_off_before_blocking, and the job runs inline on this worker.
\* Before the fix every queued job came back once no thread ran, and else the
\* job stayed queued (D-817).
PoolStartThread(f, w) ==
    /\ fib[f].step = "p_start"
    /\ \/ /\ \E t \in Threads :
                /\ pool.thread[t] = "off"
                /\ pool' = IF Fix
                           THEN [pool EXCEPT !.thread[t] = "busy", !.job[t] = Head(fib[f].jobs)]
                           ELSE [pool EXCEPT !.thread[t] = "idle"]
          /\ fib' = [fib EXCEPT ![f].step = "p_park", ![f].jobs = <<>>]
          /\ UNCHANGED <<q, idl, wk>>
       \/ /\ MayRefuse
          /\ Fix
          /\ pool' = [pool EXCEPT !.threads = @ - 1]
          /\ fib' = [fib EXCEPT ![f].state = "running", ![f].step = "p_inline"]
          /\ LET h == HandOff(w, q, idl, wk) IN q' = h.q /\ idl' = h.idl /\ wk' = h.wk
       \/ /\ MayRefuse
          /\ ~Fix
          /\ IF pool.threads - 1 > 0
             THEN /\ pool' = [pool EXCEPT !.threads = @ - 1]
                  /\ fib' = [fib EXCEPT ![f].step = "p_park"]
                  /\ UNCHANGED <<q, idl, wk>>
             ELSE /\ pool' = [pool EXCEPT !.threads = @ - 1, !.q = <<>>]
                  /\ fib' = [fib EXCEPT ![f].state = "running", ![f].jobs = pool.q,
                                        ![f].step = "p_inline"]
                  /\ LET h == HandOff(w, q, idl, wk) IN q' = h.q /\ idl' = h.idl /\ wk' = h.wk
    /\ UNCHANGED <<ch, sc, tm, cnt, evs, mon, host>>

\* park(AfterSwitch::Park(None)): no lock, no wait node.
PoolPark(f, w) ==
    /\ fib[f].step = "p_park"
    /\ fib' = [fib EXCEPT ![f].step = "p_resumed"]
    /\ Switch(w, "park")
    /\ UNCHANGED <<ch, sc, tm, q, idl, pool, cnt, evs, mon, host>>

\* Resumed with the result: a cancellation that arrived during the job is
\* delivered now and the result dropped (D-670, D-2654).
PoolResumed(f, w) ==
    /\ fib[f].step = "p_resumed"
    /\ fib' = IF fib[f].tgt THEN [fib EXCEPT ![f] = Unwound(@, f)]
              ELSE [fib EXCEPT ![f] = Next1(@)]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* The job handed back after a refusal runs inline with its completion
\* (Completion::complete), which finds its fiber running (D-2655). The worker
\* is blocked meanwhile. Before the fix all the queued jobs did, in order, and
\* a completion woke another fiber from this worker (D-817, D-1268).
PoolInline(f, w) ==
    /\ fib[f].step = "p_inline"
    /\ IF fib[f].jobs = <<>>
       THEN /\ fib' = [fib EXCEPT ![f].step = "p_resumed"]
            /\ UNCHANGED <<q, idl, wk, host, cnt, evs>>
       ELSE LET j == Head(fib[f].jobs)
                g == j.fib
                F1 == [fib EXCEPT ![f].jobs = Tail(@), ![g].mark = FALSE]
                F2 == IF WakesNothing THEN F1 ELSE [F1 EXCEPT ![g].state = WokenState(@)]
            IN /\ JobReady(j)
               /\ evs' = JobEvents(j)
               /\ fib' = F2
               /\ cnt' = [cnt EXCEPT !.pool = @ - 1, !.waiting = @ - 1, !.done = @ + 1]
               /\ IF ~WakesNothing /\ fib[g].state = "parked"
                  THEN Placed(Place(g, fib[g].pin, fib[g].wk, w, "local", q, idl, wk, host))
                  ELSE UNCHANGED <<q, idl, wk, host>>
    /\ UNCHANGED <<ch, sc, tm, pool, mon>>

\* A call after the stop gave up on the pool runs inline with the mark.
PoolGiven(f, w) ==
    /\ fib[f].step = "p_given"
    /\ JobReady(Op(f))
    /\ evs' = JobEvents(Op(f))
    /\ fib' = [fib EXCEPT ![f].mark = FALSE, ![f].step = "p_resumed"]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, mon, host>>

\* A foreign call without @blocking, or a write to a stalled standard
\* stream: the worker is blocked in it, with no mark and no hand-off.
InlineWait(f, w) ==
    /\ fib[f].step = "i_wait"
    /\ Op(f).ev \in evs
    /\ fib' = [fib EXCEPT ![f] = Next1(@)]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* The start of an operation, after the entry check.
OpStart(f, w) ==
    /\ fib[f].step = "start"
    /\ ~Done(f)
    /\ IF fib[f].tgt
       THEN EntryCheck(f, w)
       ELSE CASE Op(f).op \in {"send", "recv"} -> ChanStart(f, w)
              [] Op(f).op = "pool" -> PoolStart(f, w)
              [] Op(f).op = "inline" ->
                    /\ fib' = [fib EXCEPT ![f].step = "i_wait"]
                    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>
              [] Op(f).op = "signal" ->
                    /\ evs' = evs \cup {Op(f).ev}
                    /\ fib' = [fib EXCEPT ![f] = Next1(@)]
                    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, mon, host>>
              [] Op(f).op = "pin" ->
                    \* With the fix a kernel callback pins nothing (D-2652).
                    /\ fib' = [fib EXCEPT ![f] = Next1([@ EXCEPT !.pin = ~Fix, !.wk = w])]
                    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>
              [] Op(f).op = "unpin" ->
                    /\ fib' = [fib EXCEPT ![f] = Next1([@ EXCEPT !.pin = FALSE])]
                    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* cheby_rt_scope_close's step 1 on Root: under S's lock, end it if it has
\* no member, else register as the waiter, note_wait and park with the lock.
RootClose(f, w) ==
    /\ f = Root /\ Done(f) /\ fib[f].step = "start"
    /\ sc.lock = None
    /\ IF sc.members = {}
       THEN /\ sc' = [sc EXCEPT !.ended = TRUE]
            /\ fib' = [fib EXCEPT ![f].step = "c_end"]
            /\ UNCHANGED wk
       ELSE /\ sc' = [sc EXCEPT !.waiter = TRUE, !.lock = f]
            /\ fib' = [fib EXCEPT ![f].site = TRUE, ![f].state = "parking",
                                  ![f].step = "c_resumed"]
            /\ Switch(w, "park")
    /\ UNCHANGED <<ch, tm, q, idl, pool, cnt, evs, mon, host>>

RootCloseResumed(f, w) ==
    /\ fib[f].step = "c_resumed"
    /\ fib' = [fib EXCEPT ![f].site = FALSE, ![f].step = "start"]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon, host>>

\* Step 2 cancels the timer (TimerHandle::cancel lowers the count once),
\* step 3's at_close clears the target S, then the root's base frame ends
\* its base (close_root_base) and the fiber exits.
RootEnd(f, w) ==
    /\ fib[f].step = "c_end"
    /\ IF tm.st = "armed"
       THEN /\ tm' = [tm EXCEPT !.st = "cancelled"]
            /\ cnt' = [cnt EXCEPT !.timers = @ - 1]
       ELSE UNCHANGED <<tm, cnt>>
    /\ fib' = [fib EXCEPT ![f].tgt = FALSE, ![f].base = TRUE, ![f].step = "exit"]
    /\ Switch(w, "exit")
    /\ UNCHANGED <<ch, sc, q, idl, pool, evs, mon, host>>

\* A member leaves S under its lock (ScopeState::leave); the last one wakes
\* the waiting owner, which takes runnext. Then it exits.
MemberLeave(f, w) ==
    /\ f \in Scoped /\ Done(f) /\ fib[f].step = "start"
    /\ sc.lock = None
    /\ LET last == sc.members = {f} /\ sc.waiter
           F1 == [fib EXCEPT ![f].step = "exit"]
           K1 == [wk EXCEPT ![w].pc = "after", ![w].act = "exit"]
       IN /\ sc' = [sc EXCEPT !.members = @ \ {f}, !.waiter = IF last THEN FALSE ELSE @]
          /\ IF last
             THEN /\ fib' = [F1 EXCEPT ![Root].state = WokenState(@)]
                  /\ IF fib[Root].state = "parked"
                     THEN Placed(Place(Root, fib[Root].pin, fib[Root].wk, w, "next", q, idl, K1, host))
                     ELSE /\ wk' = K1
                          /\ UNCHANGED <<q, idl, host>>
             ELSE /\ fib' = F1
                  /\ wk' = K1
                  /\ UNCHANGED <<q, idl, host>>
    /\ UNCHANGED <<ch, tm, pool, cnt, evs, mon>>

\* A detached fiber's base frame ends its base scope and leaves its group,
\* then it exits.
DetachedEnd(f, w) ==
    /\ f \in Detached /\ Done(f) /\ fib[f].step = "start"
    /\ fib' = [fib EXCEPT ![f].base = TRUE, ![f].step = "exit"]
    /\ Switch(w, "exit")
    /\ UNCHANGED <<ch, sc, tm, q, idl, pool, cnt, evs, mon, host>>

FiberStep(f, w) ==
    \/ OpStart(f, w) \/ ChanPublish(f, w) \/ ChanPark(f, w) \/ ChanWoken(f, w)
    \/ ChanUnlink(f, w) \/ (fib[f].step = "p_submit" /\ PoolSubmit(f, w))
    \/ PoolStartThread(f, w) \/ PoolPark(f, w) \/ PoolResumed(f, w)
    \/ PoolInline(f, w) \/ PoolGiven(f, w) \/ InlineWait(f, w)
    \/ RootClose(f, w) \/ RootCloseResumed(f, w) \/ RootEnd(f, w)
    \/ MemberLeave(f, w) \/ DetachedEnd(f, w)

\* A worker's steps: its loop's, and those of the fiber it runs, whose code
\* runs on the worker's thread.
Worker(w) ==
    \/ WTop(w) \/ WParkLoop(w) \/ WParkWait(w)
    \/ WAfter(w) \/ WAfter2(w)
    \/ (wk[w].pc = "run" /\ FiberStep(wk[w].fib, w))

-----------------------------------------------------------------------------
(***************************************************************************)
(* S's timer: Shared::fire_due and ScopeTimer::fire, which runs the       *)
(* cancellation walk (cancel::cancel, ScopeState::cancel_step, reach).     *)
(***************************************************************************)

TFire ==
    /\ tm.pc = "idle" /\ tm.st = "armed"
    /\ tm' = [tm EXCEPT !.st = "fired", !.pc = "lock"]
    /\ cnt' = IF Mutation = "timer_count_first" THEN [cnt EXCEPT !.timers = @ - 1] ELSE cnt
    /\ UNCHANGED <<fib, ch, sc, q, idl, wk, pool, evs, mon, host>>

TLock ==
    /\ tm.pc = "lock" /\ sc.lock = None
    /\ IF sc.ended
       THEN /\ tm' = [tm EXCEPT !.pc = "dec"]
            /\ UNCHANGED sc
       ELSE /\ tm' = [tm EXCEPT !.pc = "reach", !.reach = sc.members \cup {Root}]
            /\ sc' = [sc EXCEPT !.lock = "timer"]
    /\ UNCHANGED <<fib, ch, q, idl, wk, pool, cnt, evs, mon, host>>

\* cancel::reach under S's lock and the fiber lock: the target, CANCEL, and
\* a published node CASed Waiting -> Cancelled.
TReach ==
    /\ tm.pc = "reach"
    /\ IF tm.reach = {}
       THEN /\ tm' = [tm EXCEPT !.pc = "wake"]
            /\ sc' = [sc EXCEPT !.lock = None]
            /\ UNCHANGED fib
       ELSE LET f == Pick1(tm.reach)
                won == fib[f].pub /\ fib[f].node = "waiting"
            IN /\ fib' = [fib EXCEPT ![f].tgt = TRUE,
                                     ![f].node = IF won THEN "cancelled" ELSE @]
               /\ tm' = [tm EXCEPT !.reach = @ \ {f},
                                   !.won = IF won THEN @ \cup {f} ELSE @]
               /\ UNCHANGED sc
    /\ UNCHANGED <<ch, q, idl, wk, pool, cnt, evs, mon, host>>

\* wake_won, outside every lock: the CAS, then the placement.
TWake ==
    /\ tm.pc = "wake"
    /\ IF tm.won = {}
       THEN /\ tm' = [tm EXCEPT !.pc = "dec"]
            /\ UNCHANGED fib
       ELSE LET f == Pick1(tm.won) IN
            /\ fib' = [fib EXCEPT ![f].state = WokenState(@)]
            /\ tm' = [tm EXCEPT !.won = @ \ {f},
                                !.pc = IF fib[f].state = "parked" THEN "push" ELSE "wake",
                                !.pushf = IF fib[f].state = "parked" THEN f ELSE None]
    /\ UNCHANGED <<ch, sc, q, idl, wk, pool, cnt, evs, mon, host>>

TPush ==
    /\ tm.pc = "push"
    /\ LET f == tm.pushf IN Placed(Place(f, fib[f].pin, fib[f].wk, NoWorker, "global", q, idl, wk, host))
    /\ tm' = [tm EXCEPT !.pc = "wake", !.pushf = None]
    /\ UNCHANGED <<fib, ch, sc, pool, cnt, evs, mon>>

\* The count falls once fire() has returned, after the wakes (D-860).
TDec ==
    /\ tm.pc = "dec"
    /\ tm' = [tm EXCEPT !.pc = "done"]
    /\ cnt' = IF Mutation = "timer_count_first" THEN cnt ELSE [cnt EXCEPT !.timers = @ - 1]
    /\ UNCHANGED <<fib, ch, sc, q, idl, wk, pool, evs, mon, host>>

Timer == TFire \/ TLock \/ TReach \/ TWake \/ TPush \/ TDec

-----------------------------------------------------------------------------
(***************************************************************************)
(* Pool threads: Pool::serve and blocking::Completion::complete.           *)
(***************************************************************************)

ThTake(t) ==
    /\ pool.thread[t] = "idle" /\ pool.q # <<>>
    /\ pool' = [pool EXCEPT !.thread[t] = "busy", !.job[t] = Head(pool.q), !.q = Tail(@)]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, cnt, evs, mon, host>>

\* A thread that waited IDLE_EXIT without a job ends; only modelled when a
\* refusal can follow it. With the fix each job of pool.q is on its way to the
\* seat of one idle thread (D-3200), and the others may end.
ThExit(t) ==
    /\ MayRefuse
    /\ pool.thread[t] = "idle"
    /\ IF Fix
       THEN Len(pool.q) < Cardinality({u \in Threads : pool.thread[u] = "idle"})
       ELSE pool.q = <<>>
    /\ pool' = [pool EXCEPT !.thread[t] = "off", !.threads = @ - 1]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, cnt, evs, mon, host>>

\* The job runs, then the completion stores the result and clears the mark.
ThRun(t) ==
    /\ pool.thread[t] = "busy"
    /\ JobReady(pool.job[t])
    /\ evs' = JobEvents(pool.job[t])
    /\ fib' = [fib EXCEPT ![pool.job[t].fib].mark = FALSE]
    /\ pool' = [pool EXCEPT !.thread[t] = "wake"]
    /\ cnt' = CASE Mutation = "pool_count_first" -> [cnt EXCEPT !.pool = @ - 1]
                [] Mutation = "leave_first" -> [cnt EXCEPT !.waiting = @ - 1, !.done = @ + 1]
                [] OTHER -> cnt
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, mon, host>>

\* The wake, unless the runtime halts or its stop gave up (D-815).
ThWake(t) ==
    /\ pool.thread[t] = "wake"
    /\ LET g == pool.job[t].fib IN
       IF WakesNothing
       THEN /\ pool' = [pool EXCEPT !.thread[t] = "release"]
            /\ UNCHANGED fib
       ELSE /\ fib' = [fib EXCEPT ![g].state = WokenState(@)]
            /\ pool' = [pool EXCEPT !.thread[t] = IF fib[g].state = "parked" THEN "push" ELSE "release"]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, cnt, evs, mon, host>>

ThPush(t) ==
    /\ pool.thread[t] = "push"
    /\ LET g == pool.job[t].fib IN Placed(Place(g, fib[g].pin, fib[g].wk, NoWorker, "global", q, idl, wk, host))
    /\ pool' = [pool EXCEPT !.thread[t] = "release"]
    /\ UNCHANGED <<fib, ch, sc, tm, cnt, evs, mon>>

\* After the wake: PoolPending::release (D-857), then blocking::leave.
ThRelease(t) ==
    /\ pool.thread[t] = "release"
    /\ cnt' = CASE Mutation = "pool_count_first" -> cnt
                [] Mutation = "leave_first" -> [cnt EXCEPT !.pool = @ - 1]
                [] OTHER -> [cnt EXCEPT !.pool = @ - 1, !.waiting = @ - 1, !.done = @ + 1]
    /\ pool' = [pool EXCEPT !.thread[t] = "idle", !.job[t] = None]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, evs, mon, host>>

Thread(t) == ThTake(t) \/ ThExit(t) \/ ThRun(t) \/ ThWake(t) \/ ThPush(t) \/ ThRelease(t)

-----------------------------------------------------------------------------
(***************************************************************************)
(* The deadlock detector: deadlock::detect, look, pass, collect (D-860).   *)
(* The report does not act: what cheby run and cheby test do with it is    *)
(* left out, so that the model can check that nothing would have run.     *)
(***************************************************************************)

\* A failed survey: the monitor forgets what its passes read.
Fail ==
    /\ mon' = [mon EXCEPT !.pc = "idle", !.cur = <<>>, !.list = <<>>, !.first = <<>>]
    /\ fib' = [f \in Fibers |-> [fib[f] EXCEPT !.seen = FALSE]]

\* The O(1) look (deadlock::look): the counts read 0, and the root is
\* parked while its base has not ended. Whether another fiber runs is left
\* to the passes, as in the code.
MLook ==
    /\ mon.pc = "idle" /\ ~mon.reported
    /\ ~host.stopping /\ ~fib[Root].base
    /\ cnt.timers = 0 /\ cnt.pool = 0
    /\ fib[Root].state = "parked"
    /\ mon' = [mon EXCEPT !.pc = "p1", !.cur = Order, !.list = <<>>]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, pool, cnt, evs, host>>

\* One fiber of a pass: PARKED, unmarked, with a wait site, or the pass
\* fails; (id, resumes) is collected: the id, and in pass 2 the check that
\* the resume count is the one pass 1 read (seen). A root whose base ended reads as busy;
\* a member that left S, or a detached fiber that left the group, is not
\* reached.
MPass ==
    /\ mon.pc \in {"p1", "p2"} /\ mon.cur # <<>>
    /\ LET f == Head(mon.cur) IN
       IF ~Present(f) /\ f # Root
       THEN /\ mon' = [mon EXCEPT !.cur = Tail(@)]
            /\ UNCHANGED fib
       ELSE IF /\ Present(f) /\ fib[f].state = "parked" /\ ~fib[f].mark /\ fib[f].site
               /\ (mon.pc = "p2" => fib[f].seen)
       THEN /\ mon' = [mon EXCEPT !.cur = Tail(@), !.list = Append(@, f)]
            /\ fib' = [fib EXCEPT ![f].seen = TRUE]
       ELSE Fail
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, host>>

\* After the walk the counts are read; two passes must collect one list.
MCount ==
    /\ mon.pc \in {"p1", "p2"} /\ mon.cur = <<>>
    /\ IF cnt.timers + cnt.pool > 0 THEN Fail
       ELSE IF mon.pc = "p1"
       THEN /\ mon' = [mon EXCEPT !.pc = "p2", !.first = mon.list, !.list = <<>>, !.cur = Order]
            /\ UNCHANGED fib
       ELSE IF mon.list = mon.first
       THEN /\ mon' = [mon EXCEPT !.pc = "collect"]
            /\ UNCHANGED fib
       ELSE Fail
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, host>>

\* collect's re-check of each fiber's state and resume count, then report.
MCollect ==
    /\ mon.pc = "collect"
    /\ LET same == \A i \in 1..Len(mon.list) :
                     fib[mon.list[i]].state = "parked" /\ fib[mon.list[i]].seen
       IN mon' = [mon EXCEPT !.pc = "idle", !.reported = same, !.list = <<>>, !.first = <<>>]
    /\ fib' = [f \in Fibers |-> [fib[f] EXCEPT !.seen = FALSE]]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, host>>

Monitor == MLook \/ MPass \/ MCount \/ MCollect

-----------------------------------------------------------------------------
(***************************************************************************)
(* The host, once Root has ended: Runtime::finish. teardown cancels each   *)
(* detached fiber through its base and waits for the group, skipping      *)
(* members blocked in a system call after two polls (D-786, D-804); stop   *)
(* sets stopping, wakes every worker and joins them, and gives up on the   *)
(* pool after two polls (D-815). A worker blocked inline is never joined:  *)
(* the runtime halts.                                                      *)
(***************************************************************************)

HWait ==
    /\ host.pc = "wait" /\ fib[Root].state = "done"
    /\ host' = [host EXCEPT !.pc = "reach", !.reach = {d \in Detached : ~fib[d].base}]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, pool, cnt, evs, mon>>

HReach ==
    /\ host.pc = "reach"
    /\ IF host.reach = {}
       THEN /\ host' = [host EXCEPT !.pc = "wake"]
            /\ UNCHANGED fib
       ELSE LET d == Pick1(host.reach)
                live == ~fib[d].base
                won == live /\ fib[d].pub /\ fib[d].node = "waiting"
            IN /\ fib' = IF live
                         THEN [fib EXCEPT ![d].tgt = TRUE,
                                          ![d].node = IF won THEN "cancelled" ELSE @]
                         ELSE fib
               /\ host' = [host EXCEPT !.reach = @ \ {d},
                                       !.won = IF won THEN @ \cup {d} ELSE @]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon>>

HWake ==
    /\ host.pc = "wake"
    /\ IF host.won = {}
       THEN /\ host' = [host EXCEPT !.pc = "td"]
            /\ UNCHANGED fib
       ELSE LET d == Pick1(host.won) IN
            /\ fib' = [fib EXCEPT ![d].state = WokenState(@)]
            /\ host' = [host EXCEPT !.won = @ \ {d},
                                    !.pc = IF fib[d].state = "parked" THEN "push" ELSE "wake",
                                    !.pushf = IF fib[d].state = "parked" THEN d ELSE None]
    /\ UNCHANGED <<ch, sc, tm, q, idl, wk, pool, cnt, evs, mon>>

HPush ==
    /\ host.pc = "push"
    /\ LET d == host.pushf
           r == Place(d, fib[d].pin, fib[d].wk, NoWorker, "global", q, idl, wk, host)
       IN /\ q' = r.q /\ idl' = r.idl /\ wk' = r.wk
          /\ host' = [r.host EXCEPT !.pc = "wake", !.pushf = None]
    /\ UNCHANGED <<fib, ch, sc, tm, pool, cnt, evs, mon>>

\* The teardown's wait: done when every member ended; skipped when two
\* polls in a row find every member left blocked in a system call.
HTeardown ==
    /\ host.pc = "td"
    /\ LET left == {d \in Detached : ~fib[d].base}
       IN IF left = {}
          THEN host' = [host EXCEPT !.pc = "stop"]
          ELSE IF \A d \in left : fib[d].mark
          THEN host' = IF host.stuck >= 1 THEN [host EXCEPT !.pc = "stop"]
                       ELSE [host EXCEPT !.stuck = @ + 1]
          ELSE /\ host.stuck # 0
               /\ host' = [host EXCEPT !.stuck = 0]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, pool, cnt, evs, mon>>

\* Runtime::stop: the flag, then wake_idle.
HStop ==
    /\ host.pc = "stop"
    /\ host' = [host EXCEPT !.pc = "join", !.stopping = TRUE]
    /\ wk' = [w \in Workers |-> [wk[w] EXCEPT !.parker = "notified"]]
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, pool, cnt, evs, mon>>

\* join_workers with poll_stop.
HJoin ==
    /\ host.pc = "join"
    /\ LET blocked == \E w \in Workers :
                        wk[w].pc = "run" /\ fib[wk[w].fib].mark /\ fib[wk[w].fib].state = "running"
           idle == \A w \in Workers : wk[w].pc # "run"
       IN IF \A w \in Workers : wk[w].pc = "ended"
          THEN /\ host' = [host EXCEPT !.pc = "done"]
               /\ UNCHANGED cnt
          ELSE IF blocked
          THEN /\ host' = [host EXCEPT !.pc = "done", !.halted = TRUE]
               /\ UNCHANGED cnt
          ELSE IF idle /\ HoldsStop
          THEN IF host.poll = cnt.done + 1
               THEN /\ cnt' = [cnt EXCEPT !.givenUp = TRUE]
                    /\ UNCHANGED host
               ELSE /\ host' = [host EXCEPT !.poll = cnt.done + 1]
                    /\ UNCHANGED cnt
          ELSE /\ host.poll # NoPoll
               /\ host' = [host EXCEPT !.poll = NoPoll]
               /\ UNCHANGED cnt
    /\ UNCHANGED <<fib, ch, sc, tm, q, idl, wk, pool, evs, mon>>

Host == HWait \/ HReach \/ HWake \/ HPush \/ HTeardown \/ HStop \/ HJoin

-----------------------------------------------------------------------------
Next ==
    \/ \E w \in Workers : Worker(w)
    \/ \E w \in Workers : MRetake(w)
    \/ Timer
    \/ \E t \in Threads : Thread(t)
    \/ Monitor
    \/ Host

Fairness ==
    /\ \A w \in Workers : WF_vars(Worker(w))
    /\ \A w \in Workers : WF_vars(MRetake(w))
    /\ WF_vars(Timer)
    /\ \A t \in Threads : WF_vars(Thread(t))
    /\ WF_vars(Monitor)
    /\ WF_vars(Host)

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(***************************************************************************)
(* The properties (D-2615).                                                *)
(***************************************************************************)

\* Where a fiber is held as runnable or running: each queue, a worker, a
\* waker between its CAS and its placement.
InWorker(f, w) ==
    CountIn(q.loc[w], f) + CountIn(q.tgt[w], f) + (IF q.next[w] = f THEN 1 ELSE 0)
    + (IF wk[w].pc \in {"run", "after", "after2"} /\ wk[w].fib = f THEN 1 ELSE 0)

RECURSIVE SumW(_, _)
SumW(f, S) == IF S = {} THEN 0 ELSE LET w == Pick1(S) IN InWorker(f, w) + SumW(f, S \ {w})

Holds(f) ==
    CountIn(q.inj, f) + SumW(f, Workers)
    + (IF tm.pushf = f THEN 1 ELSE 0) + (IF host.pushf = f THEN 1 ELSE 0)
    + Cardinality({t \in Threads : pool.thread[t] = "push" /\ pool.job[t].fib = f})

\* A fiber is woken once per park: it is held in at most one place, and a
\* fiber held as runnable is RUNNABLE (part of D-2367's third property, and
\* what a double wake would break).
WokenOnce ==
    \A f \in Fibers :
        /\ Holds(f) <= 1
        /\ fib[f].state = "runnable" => Holds(f) = 1 \/ (fib[f].pin /\ wk[fib[f].wk].pc = "ended")
        /\ fib[f].state \in {"parked", "done"} => Holds(f) = 0

\* No wake-up is lost (D-2367): a parked fiber whose wait was settled has a
\* waker that has not woken it yet.
NoLostWake ==
    \A f \in Fibers :
        fib[f].state = "parked" =>
            /\ fib[f].node \in {"claimed", "cancelled"} => f \in tm.won \cup host.won
            /\ (fib[f].step = "c_resumed" => sc.members # {})
            /\ (fib[f].step = "p_resumed" /\ ~fib[f].mark =>
                   \/ WakesNothing
                   \/ \E t \in Threads : pool.thread[t] = "wake" /\ pool.job[t].fib = f)

\* A cancellation reaches each fiber once (D-2367): it is delivered at most
\* once.
CancelOnce == \A f \in Fibers : fib[f].deliv <= 1

\* The ground truth of a deadlock (D-724, D-857): the root has not ended,
\* every fiber of the domain is parked in one of D-858's waits or has ended,
\* its wait is not settled, and nothing is pending: no timer, no pool job,
\* no walk or wake in flight. A fiber that has exited and that only its
\* worker's retire is left of has ended: it can act on nothing.
DeadlockedNow ==
    /\ ~fib[Root].base
    /\ \A f \in Fibers :
          \/ fib[f].state = "done"
          \/ fib[f].step = "exit"
          \/ /\ fib[f].state = "parked"
             /\ fib[f].site /\ ~fib[f].mark /\ fib[f].node \in {"none", "waiting"}
    /\ cnt.timers = 0 /\ cnt.pool = 0
    /\ tm.pc \in {"idle", "done"}

\* A report is made only for a deadlock (the first half of "exactly when").
ReportSound == mon.reported => DeadlockedNow

\* The second half, as a property: a deadlock is reported.
DeadlockReported == DeadlockedNow ~> mon.reported

\* A deadlock is stable: no fiber can act once it holds.
DeadlockStable == [][DeadlockedNow => DeadlockedNow']_vars

\* After a report no fiber's state ever changes but that of one that has
\* exited and is retired: the report was right whatever the detector's own
\* reading of the state.
ReportFinal ==
    [][mon.reported =>
         \A f \in Fibers : fib[f].step = "exit" \/ fib'[f].state = fib[f].state]_vars

\* Every runnable fiber runs, unless the runtime halted or its stop gave up
\* on the pool (D-815) (liveness half of "no wake-up is lost"; D-1321's
\* first limit breaks it).
WakeRuns ==
    \A f \in Fibers :
        fib[f].state = "runnable" ~> (fib[f].state = "running" \/ host.halted \/ cnt.givenUp)

\* A fiber the cancellation reached unwinds, or ends first, or has its target
\* cleared by its own scope's close, unless the runtime halted or its stop
\* gave up on the pool.
CancelDelivered ==
    \A f \in Fibers :
        fib[f].tgt ~> \/ fib[f].deliv = 1 \/ ~fib[f].tgt \/ fib[f].state = "done"
                      \/ host.halted \/ cnt.givenUp

\* The program ends or a deadlock is reported (D-1321's limits break it).
Progress == <>(host.pc = "done" \/ mon.reported)

\* Once every worker ended at the stop, no fiber is left runnable but one
\* pinned to a worker that ended (D-821), unless the stop gave up on the
\* pool: then a completion that made its fiber runnable just before the
\* give-up leaves it queued, and the fiber is abandoned as D-815 abandons
\* every fiber still on the pool.
StopLeavesNothing ==
    (host.stopping /\ ~cnt.givenUp /\ \A w \in Workers : wk[w].pc = "ended") =>
        \A f \in Fibers : fib[f].state = "runnable" => fib[f].pin

=============================================================================
