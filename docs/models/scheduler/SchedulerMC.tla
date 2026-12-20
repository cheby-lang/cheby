---------------------------- MODULE SchedulerMC ----------------------------
(***************************************************************************)
(* The scenarios that Scheduler.tla is checked on (D-2617). Each .cfg file *)
(* beside this one substitutes one scenario's constants and names the     *)
(* properties it checks, with the outcome expected in its first line.     *)
(***************************************************************************)
EXTENDS Scheduler

\* Two workers, as the smallest runtime where a fiber can be stolen,
\* migrate and wait behind a blocked worker.
W2 == {1, 2}

\* cancel: a timed scope whose timer races the channel. Root receives, a
\* sends once, b receives: one receiver gets the value and the other waits
\* until the timer cancels S (fiber::timeout), or S ends first and the
\* close cancels the timer.
CancelFibers == {"root", "a", "b"}
CancelScoped == {"a", "b"}
CancelProg == [f \in CancelFibers |->
                 CASE f = "root" -> <<Recv>>
                   [] f = "a" -> <<Send>>
                   [] f = "b" -> <<Recv>>]
CancelOrder == <<"root", "a", "b">>

\* deadlock: the same program without the timer, and a's send after a
\* blocking-pool job: one receiver always waits for ever, which the detector
\* must report, and never while the job is pending.
DeadlockProg == [f \in CancelFibers |->
                   CASE f = "root" -> <<Recv>>
                     [] f = "a" -> <<Pool("plain", "x"), Send>>
                     [] f = "b" -> <<Recv>>]

\* live: no deadlock. Root receives what a sends after a pool job, and b
\* sends into the buffer of one.
LiveProg == [f \in CancelFibers |->
               CASE f = "root" -> <<Recv, Recv>>
                 [] f = "a" -> <<Pool("plain", "x"), Send>>
                 [] f = "b" -> <<Send>>]

\* stop: a detached fiber on the pool when Root ends; the teardown cancels
\* it, and the stop runs it to its end, or gives up on the pool.
StopFibers == {"root", "d"}
StopProg == [f \in StopFibers |->
               CASE f = "root" -> <<>>
                 [] f = "d" -> <<Pool("plain", "x"), Recv>>]
StopOrder == <<"root", "d">>

\* pinned (D-1321's first limit): Root, pinned by a kernel callback, waits
\* in a receive; x sends, which wakes Root onto x's worker's targeted queue,
\* then blocks that worker in a call that waits for what Root does next.
PinFibers == {"root", "x"}
PinProg == [f \in PinFibers |->
              CASE f = "root" -> <<Pin, Recv, Signal("e"), Unpin>>
                [] f = "x" -> <<Send, Inline("e")>>]
PinOrder == <<"root", "x">>

\* runnext: the same without the pin. A send's wake puts Root in x's
\* worker's runnext slot, which no other worker takes.
NextProg == [f \in PinFibers |->
               CASE f = "root" -> <<Recv, Signal("e")>>
                 [] f = "x" -> <<Send, Inline("e")>>]

\* pool (D-1321's second limit): one pool thread, and a job that waits for
\* a later job.
PoolFibers == {"root", "a", "b"}
PoolScoped == {"a", "b"}
PoolProg == [f \in PoolFibers |->
               CASE f = "root" -> <<>>
                 [] f = "a" -> <<Pool("wait", "e")>>
                 [] f = "b" -> <<Pool("signal", "e")>>]
PoolOrder == <<"root", "a", "b">>

=============================================================================
