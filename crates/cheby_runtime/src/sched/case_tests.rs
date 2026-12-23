//! Tests of taking turns in a controlled case (D-2041, D-2042, D-2044,
//! D-2052, D-2065, D-1841): the members of a case act one at a time on the
//! M:N scheduler, at eight workers and under the migration stress mode
//! (review finding 19), and the monitor leaves a domain with an open case
//! alone.
//!
//! The cases are opened as std's runner opens them (`property::start`,
//! `property::begin`), on a root of a group, and their members are made
//! with `sched::testing::spawn`, which goes through `create_fiber`. There
//! are no decision points before steps WC and FD, so a member passes its
//! turn by parking, by exiting or with `testing::yield_turn`, which hands
//! the turn over as a decision does. A plain requeue keeps the turn. Waits
//! are bounded with `testing::hang` and `testing::scaled` (D-872).

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::blocking::{Hooks, Probe, run_blocking_in};
use super::case::{self, CaseRef, Phase};
use super::case_hooks;
use super::fiber::{AfterSwitch, park};
use super::io::{Direction, IoHandle};
use super::testing::{self, Mailbox};
use super::turn::Turn;
use super::{DetachedGroup, Runtime, TimerTarget, WaitOp, deadlock};
use crate::abi::Word;
use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::EntryOutcome;
use crate::fiber_ops::Owned;
use crate::fiber_ops::cancel::{self, cheby_fiber_sys_cancel};
use crate::fiber_ops::channel::cheby_channel_sys_receive_for;
use crate::fiber_ops::detached_tests::send_on;
use crate::fiber_ops::detached_tests::{
    self, close_scope, detach, hold, new_channel, open_scope, receive_on, release, spawn_into,
    yield_until,
};
use crate::fiber_ops::scope::cheby_fiber_take_failure;
use crate::pool::Pool;
use crate::property::{self, CaseFlags, Mode};
use crate::values;

/// The members of a case as `CaseSched::seen` lists them.
type Members = Vec<(u32, Phase)>;

/// What the host watches of a fiber's IO wait: its handle and its case.
type Watched = (Arc<IoHandle>, CaseRef);

/// The worker count of the tests that claim "never at once" (finding 19).
const WORKERS: usize = 8;

/// The migration stress mode off, then on.
const STRESS: [bool; 2] = [false, true];

/// Runs `body` as the body of a generated case, on a root of a new group
/// in `runtime`, and returns the word it returned.
fn in_a_case(runtime: &Runtime, body: impl FnOnce(&ExecCtx) -> u64 + Send + 'static) -> u64 {
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let outcome = testing::start_root_in(runtime, &config, &group, move |me| {
        assert!(property::start(me) > 0);
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        let word = body(me);
        property::end_case(me);
        property::end(me);
        word
    })
    .recv_timeout(testing::hang())
    .expect("the root fiber hung");
    match outcome {
        EntryOutcome::Returned(word) => word,
        other @ (EntryOutcome::Panicked(_)
        | EntryOutcome::Exited(_)
        | EntryOutcome::Deadlocked(_)) => {
            panic!("the root did not return: {other:?}")
        }
    }
}

/// The case object of `me`'s case.
fn case_of(me: &ExecCtx) -> CaseRef {
    property::case_ref(me).expect("the fiber is in a case")
}

/// Counts the fiber as running for a moment: `most` keeps the most fibers
/// seen running at once.
fn act(running: &AtomicUsize, most: &AtomicUsize) {
    let now = running.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    most.fetch_max(now, Ordering::SeqCst);
    for _ in 0..200 {
        std::hint::spin_loop();
    }
    running.fetch_sub(1, Ordering::SeqCst);
}

/// Waits on the host until `ready` holds, or panics after
/// [`testing::hang`].
fn wait_until(ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(
            started.elapsed() < testing::hang(),
            "the host waited too long"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

/// A thread that wakes every fiber parked on one of `boxes` until `stop`
/// is set: the wakes come from outside the case.
fn waker(boxes: Arc<Vec<Mailbox>>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            for mailbox in boxes.iter() {
                if mailbox.parked() && mailbox.peek().is_none() {
                    mailbox.send(1, false);
                }
            }
            thread::yield_now();
        }
    })
}

/// D-2041, D-2044, finding 19: two and eight members that spin through
/// parks, wakes from another thread, requeues and hand-overs never run at
/// once, at eight workers, with and without the migration stress mode; each
/// counts the fibers running at once. Every member leaves the list at its
/// end, and the body's fiber acts last.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_members_never_act_at_once() {
    const ROUNDS: usize = 30;
    for members in [2_usize, 8] {
        for stress in STRESS {
            let runtime = testing::tuned(WORKERS, stress, true);
            let boxes: Arc<Vec<Mailbox>> =
                Arc::new((0..members).map(|_| Mailbox::default()).collect());
            let stop = Arc::new(AtomicBool::new(false));
            let host = waker(Arc::clone(&boxes), Arc::clone(&stop));
            let running = Arc::new(AtomicUsize::new(0));
            let most = Arc::new(AtomicUsize::new(0));
            let (counted, highest) = (Arc::clone(&running), Arc::clone(&most));
            let left = in_a_case(&runtime, move |me| {
                let done = Arc::new(AtomicUsize::new(0));
                for index in 0..members {
                    let (boxes, running, most, done) = (
                        Arc::clone(&boxes),
                        Arc::clone(&counted),
                        Arc::clone(&highest),
                        Arc::clone(&done),
                    );
                    testing::spawn(me, false, move |member| {
                        for round in 0..ROUNDS {
                            act(&running, &most);
                            park(member, AfterSwitch::Requeue);
                            act(&running, &most);
                            match round % 3 {
                                0 => {
                                    boxes[index].receive(member);
                                }
                                1 => testing::yield_turn(member),
                                _ => {}
                            }
                        }
                        done.fetch_add(1, Ordering::SeqCst);
                    });
                }
                let started = Instant::now();
                while done.load(Ordering::SeqCst) < members {
                    assert!(started.elapsed() < testing::hang(), "the members hung");
                    act(&counted, &highest);
                    testing::yield_turn(me);
                }
                let case = case_of(me).seen();
                assert_eq!(case.members, [(1, Phase::Acting)], "every member left");
                assert_eq!(case.acting, Some(1));
                u64::try_from(case.members.len()).unwrap()
            });
            stop.store(true, Ordering::SeqCst);
            host.join().unwrap();
            assert_eq!(left, 1);
            assert_eq!(
                most.load(Ordering::SeqCst),
                1,
                "{members} members, stress {stress}: fibers of the case ran at once"
            );
            runtime.shutdown();
        }
    }
}

/// D-2041: a member that hands its turn to another (`AfterSwitch::HandOver`)
/// runs again only after the other parks, and meanwhile the case holds it
/// in no queue; a member spawned while the body acts is held until then.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_hand_over_holds_the_yielding_member_until_the_other_parks() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        let mailbox = Arc::new(Mailbox::default());
        let wakes = Arc::clone(&mailbox);
        let host = thread::spawn(move || {
            wait_until(|| wakes.parked());
            wakes.send(1, false);
        });
        in_a_case(&runtime, move |me| {
            let case = case_of(me);
            assert!(case.holds_token(), "an open case holds its domain's token");
            let parking = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicBool::new(false));
            let seen: Arc<Mutex<Option<Members>>> = Arc::default();
            let (watched, parks, ended, saw) = (
                case.clone(),
                Arc::clone(&parking),
                Arc::clone(&done),
                Arc::clone(&seen),
            );
            testing::spawn(me, false, move |member| {
                *saw.lock() = Some(watched.seen().members);
                parks.store(true, Ordering::SeqCst);
                mailbox.receive(member);
                ended.store(true, Ordering::SeqCst);
            });
            park(me, AfterSwitch::Requeue);
            assert_eq!(*seen.lock(), None, "a plain requeue keeps the turn");
            assert_eq!(case.seen().members, [(1, Phase::Acting), (2, Phase::Held)]);
            assert!(case::pass_turn(me), "the member is held");
            assert!(
                parking.load(Ordering::SeqCst),
                "the member ran and parked first"
            );
            assert_eq!(
                *seen.lock(),
                Some(vec![(1, Phase::Held), (2, Phase::Acting)]),
                "the yielding fiber was held while the member acted"
            );
            yield_until(me, || done.load(Ordering::SeqCst));
            assert!(!case::pass_turn(me), "no member is left to hand over to");
            0
        });
        host.join().unwrap();
        runtime.shutdown();
    }
}

/// D-2044: when every member waits, the case is idle; a member woken from
/// another thread then acts with no choice, and a member it wakes is held
/// until it ends.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_member_woken_from_another_thread_acts_in_an_idle_case() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        let body_box = Arc::new(Mailbox::default());
        let member_box = Arc::new(Mailbox::default());
        let (case_tx, case_rx) = mpsc::channel::<CaseRef>();
        let (idle_tx, idle_rx) = mpsc::channel::<Option<u32>>();
        let host = {
            let (body_box, member_box) = (Arc::clone(&body_box), Arc::clone(&member_box));
            thread::spawn(move || {
                let case = case_rx.recv_timeout(testing::hang()).unwrap();
                wait_until(|| {
                    body_box.parked() && member_box.parked() && case.seen().acting.is_none()
                });
                idle_tx.send(case.seen().acting).unwrap();
                member_box.send(1, false);
            })
        };
        let acting: Arc<Mutex<Option<Option<u32>>>> = Arc::default();
        let saw = Arc::clone(&acting);
        in_a_case(&runtime, move |me| {
            let case = case_of(me);
            case_tx.send(case.clone()).unwrap();
            let (wakes, watched) = (Arc::clone(&body_box), case.clone());
            testing::spawn(me, false, move |member| {
                member_box.receive(member);
                *saw.lock() = Some(watched.seen().acting);
                wakes.send(2, false);
                assert_eq!(
                    watched.seen().members,
                    [(1, Phase::Held), (2, Phase::Acting)],
                    "the woken body is held while the member acts"
                );
            });
            assert_eq!(body_box.receive(me), 2);
            assert_eq!(case.seen().members, [(1, Phase::Acting)]);
            0
        });
        host.join().unwrap();
        assert_eq!(idle_rx.recv().unwrap(), None, "the case was idle");
        assert_eq!(*acting.lock(), Some(Some(2)), "the woken member acted");
        runtime.shutdown();
    }
}

/// D-2652, D-2041: a member that the case chooses while a kernel callback
/// is on its stack is placed as any other member: it takes its turns and
/// ends, with the callback still on its stack at each turn.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_chosen_member_inside_a_callback_is_placed_as_any_other() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        in_a_case(&runtime, |me| {
            let done = Arc::new(AtomicBool::new(false));
            let turns = Arc::new(AtomicUsize::new(0));
            let (ended, counted) = (Arc::clone(&done), Arc::clone(&turns));
            testing::spawn(me, false, move |member| {
                member.sched.enter_callback();
                for _ in 0..20 {
                    testing::yield_turn(member);
                    if member.sched.in_callback() {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                }
                member.sched.leave_callback();
                ended.store(true, Ordering::SeqCst);
            });
            yield_until(me, || done.load(Ordering::SeqCst));
            assert_eq!(
                turns.load(Ordering::SeqCst),
                20,
                "turns inside the callback"
            );
            0
        });
        runtime.shutdown();
    }
}

/// D-1841, D-2065, finding 18: a member that waits on a blocking-pool job
/// keeps the turn while another member is held, also when the job ends
/// before the worker's hook runs (the wake then finds the fiber
/// `PARKING`); the held member acts once the first one passes the turn.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_member_in_a_blocking_job_keeps_the_turn() {
    for stress in STRESS {
        for before_park in [false, true] {
            let runtime = testing::tuned(WORKERS, stress, true);
            let ran = Arc::new(AtomicBool::new(false));
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let watched = Arc::clone(&ran);
            let host = thread::spawn(move || {
                if !before_park {
                    thread::sleep(testing::scaled(Duration::from_millis(50)));
                    assert!(
                        !watched.load(Ordering::SeqCst),
                        "the held member acted during the job"
                    );
                }
                // With `before_park` the job never waits for it.
                let _ = release_tx.send(());
            });
            let marked = Arc::clone(&ran);
            in_a_case(&runtime, move |me| {
                let set = Arc::clone(&marked);
                testing::spawn(me, false, move |_| set.store(true, Ordering::SeqCst));
                let probe = Arc::new(Probe::default());
                probe
                    .complete_before_park
                    .store(before_park, Ordering::SeqCst);
                let hooks = Hooks {
                    probe: Some(Arc::clone(&probe)),
                };
                let job = move || {
                    if !before_park {
                        release_rx.recv_timeout(testing::hang()).unwrap();
                    }
                };
                run_blocking_in(Pool::global(), me, job, &hooks).unwrap();
                assert!(
                    !marked.load(Ordering::SeqCst),
                    "the held member acted during the job (before park: {before_park})"
                );
                yield_until(me, || marked.load(Ordering::SeqCst));
                0
            });
            host.join().unwrap();
            runtime.shutdown();
        }
    }
}

/// A connected loopback pair: the fiber's end, non-blocking for `mio`, and
/// the host's blocking end.
fn pair() -> (mio::net::TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (fiber, _) = listener.accept().unwrap();
    fiber.set_nonblocking(true).unwrap();
    (mio::net::TcpStream::from_std(fiber), host)
}

/// One read of `stream` through `handle`, parking on the socket until it
/// is readable; `None` when the wait was cancelled.
fn read_some(me: &ExecCtx, handle: &IoHandle, stream: &mut mio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buffer = [0_u8; 64];
    let read = handle
        .wait(me, Direction::Read, &mut || stream.read(&mut buffer))
        .ok()?;
    let count = read.unwrap();
    Some(buffer.get(..count).unwrap().to_vec())
}

/// D-2065, D-2044, findings 3 and 4: two members on one `Turn`, the holder
/// in an IO wait: the waiter's park passes the case's turn on (a wait for a
/// handle's lock is an ordinary one), the holder's wake makes it act, and
/// the case does not stall. Only the IO wait counts as a wait on the
/// system.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_members_on_one_turn_pass_the_turn_while_the_holder_waits_on_io() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        let (mut stream, mut host_end) = pair();
        let turn = Arc::new(Turn::new());
        let (case_tx, case_rx) = mpsc::channel::<CaseRef>();
        let host = {
            let turn = Arc::clone(&turn);
            thread::spawn(move || {
                let case = case_rx.recv_timeout(testing::hang()).unwrap();
                wait_until(|| case.external_waits() == 1 && turn.probe() == (true, 1));
                host_end.write_all(b"ping").unwrap();
                let mut back = [0_u8; 4];
                host_end.read_exact(&mut back).unwrap();
                assert_eq!(&back, b"pong");
            })
        };
        in_a_case(&runtime, move |me| {
            let case = case_of(me);
            case_tx.send(case.clone()).unwrap();
            let shared = Arc::clone(me.sched.runtime().unwrap());
            let handle = Arc::new(IoHandle::register(&shared, &mut stream).unwrap());
            let done = Arc::new(AtomicUsize::new(0));
            let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
            {
                let (turn, handle, done, order) = (
                    Arc::clone(&turn),
                    Arc::clone(&handle),
                    Arc::clone(&done),
                    Arc::clone(&order),
                );
                testing::spawn(me, false, move |holder| {
                    let guard = turn.take(holder).unwrap();
                    order.lock().push("holder takes");
                    let got = read_some(holder, &handle, &mut stream).unwrap();
                    assert_eq!(got, b"ping");
                    let written =
                        handle.wait(holder, Direction::Write, &mut || stream.write(b"pong"));
                    assert_eq!(written.unwrap().unwrap(), 4);
                    order.lock().push("holder releases");
                    drop(guard);
                    handle.deregister(&mut stream);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            {
                let (turn, done, order) =
                    (Arc::clone(&turn), Arc::clone(&done), Arc::clone(&order));
                testing::spawn(me, false, move |waiter| {
                    let guard = turn.take(waiter).unwrap();
                    order.lock().push("waiter takes");
                    drop(guard);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            yield_until(me, || done.load(Ordering::SeqCst) == 2);
            assert_eq!(
                *order.lock(),
                ["holder takes", "holder releases", "waiter takes"]
            );
            assert_eq!(case.external_waits(), 0, "every wait on the system ended");
            0
        });
        host.join().unwrap();
        runtime.shutdown();
    }
}

/// D-2044, D-1971: an IO wait of a member counts 1 on its case while it is
/// armed, and 0 after the wake that ends it, and after a cancellation that
/// ends it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_io_wait_counts_as_a_wait_on_the_system() {
    let runtime = testing::tuned(2, false, true);
    let (stream, mut host_end) = pair();
    let slot: Arc<Mutex<Option<Watched>>> = Arc::default();
    let cancel_now = Arc::new(AtomicBool::new(false));
    let seen: Arc<Mutex<Vec<usize>>> = Arc::default();
    let host = {
        let (slot, cancel_now, seen) = (
            Arc::clone(&slot),
            Arc::clone(&cancel_now),
            Arc::clone(&seen),
        );
        thread::spawn(move || {
            wait_until(|| slot.lock().is_some());
            let (handle, case) = slot.lock().clone().unwrap();
            wait_until(|| handle.armed(Direction::Read));
            assert_eq!(case.external_waits(), 1, "an armed wait counts");
            host_end.write_all(b"ping").unwrap();
            wait_until(|| {
                seen.lock().len() == 1
                    && handle.armed(Direction::Read)
                    && case.external_waits() == 1
            });
            cancel_now.store(true, Ordering::SeqCst);
            // The host's end stays open until the root has returned: a
            // close before the cancellation reaches the member would end
            // its read with the end of the stream instead.
            host_end
        })
    };
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let counts = Arc::clone(&seen);
    let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
        let scope = open_scope(me);
        let child = spawn_into(me, scope, move |fiber| {
            let mut stream = stream;
            assert!(property::start(fiber) > 0);
            property::begin(fiber, Mode::Generate, Vec::new(), 0, false, true);
            let case = case_of(fiber);
            let shared = Arc::clone(fiber.sched.runtime().unwrap());
            let handle = Arc::new(IoHandle::register(&shared, &mut stream).unwrap());
            *slot.lock() = Some((Arc::clone(&handle), case.clone()));
            assert_eq!(read_some(fiber, &handle, &mut stream).unwrap(), b"ping");
            counts.lock().push(case.external_waits());
            assert_eq!(read_some(fiber, &handle, &mut stream), None, "cancelled");
            counts.lock().push(case.external_waits());
            handle.deregister(&mut stream);
            property::end_case(fiber);
            property::end(fiber);
            0
        });
        yield_until(me, || cancel_now.load(Ordering::SeqCst));
        // SAFETY: the running fiber's context and a live scope.
        unsafe { cheby_fiber_sys_cancel(std::ptr::from_ref(me).cast_mut(), scope) };
        close_scope(me, scope);
        release(child);
        0
    })
    .recv_timeout(testing::hang())
    .expect("the root fiber hung");
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    drop(host.join().unwrap());
    assert_eq!(
        *seen.lock(),
        [0, 0],
        "the count after the wake, after the cancellation"
    );
    runtime.shutdown();
}

/// D-2052, refines D-860: an open case holds a token in its domain's
/// counts, so the monitor judges no domain while one of its cases is open,
/// even when every fiber of the domain is parked: no pass confirms, no
/// report is made, and no survey starts once the case is open; once the
/// case was cancelled from outside and closed, the token is back and the
/// monitor surveys the domain again.
///
/// One survey may still start while the case opens: `look` reads the
/// counts before the roots' states, with no lock across both, so a look
/// that read the counts before the case opened and the root after it
/// parked starts a survey, whose passes then give up at their own reading
/// of the counts. So the test samples the survey count once the root has
/// parked and settled, and checks that it does not grow.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_open_case_keeps_the_monitor_from_its_domain() {
    let runtime = testing::tuned_detecting(2, false, true);
    runtime
        .shared
        .probe
        .eager_detection
        .store(true, Ordering::SeqCst);
    let domain = Domain::new();
    let key = Arc::as_ptr(&domain).addr();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let root_box = Arc::new(Mailbox::default());
    let opened = Arc::new(AtomicBool::new(false));
    let tokens: Arc<Mutex<Vec<usize>>> = Arc::default();
    let root = {
        let (root_box, opened, tokens) = (
            Arc::clone(&root_box),
            Arc::clone(&opened),
            Arc::clone(&tokens),
        );
        testing::start_root_in(&runtime, &config, &group, move |me| {
            let scope = open_scope(me);
            let begun = Arc::clone(&opened);
            let child = spawn_into(me, scope, move |fiber| {
                assert!(property::start(fiber) > 0);
                property::begin(fiber, Mode::Generate, Vec::new(), 0, false, true);
                // Made in the case, which may use no channel from outside
                // (D-2055).
                let (tx, rx) = new_channel(fiber, 0);
                begun.store(true, Ordering::SeqCst);
                let got = receive_on(fiber, rx);
                assert!(got.is_none(), "the receive was cancelled");
                release(tx);
                release(rx);
                0
            });
            yield_until(me, || opened.load(Ordering::SeqCst));
            let counts = deadlock::counts_of(me).unwrap();
            tokens.lock().push(counts.cases());
            root_box.receive(me);
            // SAFETY: the running fiber's context and a live scope.
            unsafe { cheby_fiber_sys_cancel(std::ptr::from_ref(me).cast_mut(), scope) };
            close_scope(me, scope);
            release(child);
            tokens.lock().push(counts.cases());
            root_box.receive(me);
            0
        })
    };
    let probe = &runtime.shared.probe;
    wait_until(|| root_box.parked());
    thread::sleep(testing::scaled(Duration::from_millis(50)));
    let surveys = probe.surveys_of(key);
    assert!(surveys <= 1, "{surveys} surveys raced the case's opening");
    thread::sleep(testing::scaled(Duration::from_millis(200)));
    assert_eq!(
        probe.surveys_of(key),
        surveys,
        "the monitor surveyed a domain with an open case"
    );
    assert_eq!(
        probe.confirmations.load(Ordering::SeqCst),
        0,
        "the monitor judged a domain with an open case"
    );
    assert_eq!(probe.reports_of(key), 0);
    root_box.send(1, false);
    wait_until(|| root_box.parked() && tokens.lock().len() == 2);
    wait_until(|| probe.surveys_of(key) > 0);
    root_box.send(2, false);
    let outcome = root.recv_timeout(testing::hang()).expect("the root hung");
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    assert_eq!(
        *tokens.lock(),
        [1, 0],
        "the token while the case is open, then after"
    );
    assert_eq!(probe.reports_of(key), 0);
    runtime.shutdown();
}

/// The two senders a case made, held for the root that sends on them from
/// outside the case, which nothing checks (D-2055).
type Senders = Arc<Mutex<Option<(Owned, Owned)>>>;

/// The two channels of a case's members, made by `fiber` in its case,
/// which may use no channel from outside (D-2055): the receivers, held for
/// its members; the senders go into `senders` for the root.
fn channels_in_case(fiber: &ExecCtx, senders: &Senders) -> (Owned, Owned) {
    let (tx_a, rx_a) = new_channel(fiber, 0);
    let (tx_b, rx_b) = new_channel(fiber, 0);
    *senders.lock() = Some((hold(tx_a), hold(tx_b)));
    let held = (hold(rx_a), hold(rx_b));
    for word in [tx_a, tx_b, rx_a, rx_b] {
        release(word);
    }
    held
}

/// What `CaseSched::walked` reads: the world record and the decisions.
type Walked = (Vec<i64>, u64);

/// The running fiber's context as a kernel takes it.
fn ctx_of(me: &ExecCtx) -> *mut ExecCtx {
    std::ptr::from_ref(me).cast_mut()
}

/// The flags of a case that renders its draws and keeps its output.
const RENDERED: CaseFlags = CaseFlags {
    render: true,
    keep_output: true,
    races: false,
    faults: false,
};

/// Opens the case's scope as std's runner does, a scope whose body calls
/// `sys_case_enter` first (D-2039); returns its handle, owned.
fn open_case_scope(me: &ExecCtx) -> Word {
    let scope = open_scope(me);
    property::enter_case(me);
    scope
}

/// Closes the case's scope that an ending cancelled (D-2050): the scope
/// was its own target with no first cause, so it fails and returns (kind
/// 1), and its failure is let go.
fn close_ended_scope(me: &ExecCtx, scope: Word) {
    assert!(!close_scope(me, scope), "the cancelled case's scope fails");
    // SAFETY: the running fiber's context, right after a failed close.
    release(unsafe { cheby_fiber_take_failure(ctx_of(me)) });
}

/// D-1838, D-2049, D-2052: two members of a case that wait on each other,
/// so that the pick finds no candidate and no wait on the system, end the
/// case as a deadlock, with one line per member in D-858's order. The
/// case's scope is cancelled, so the body's receive gives up, and the
/// monitor, which an open case keeps away, judges nothing. At one worker
/// and at eight.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_members_that_wait_on_each_other_end_as_a_deadlock() {
    for threads in [1, WORKERS] {
        let runtime = testing::tuned_detecting(threads, false, true);
        runtime
            .shared
            .probe
            .eager_detection
            .store(true, Ordering::SeqCst);
        let domain = Domain::new();
        let key = Arc::as_ptr(&domain).addr();
        let group = DetachedGroup::new();
        let config = detached_tests::config(&domain);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
            assert!(property::start(me) > 0);
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            // Made in the case, which may use no channel from outside
            // (D-2055); used outside it afterwards, which nothing checks.
            let (tx_a, rx_a) = new_channel(me, 0);
            let (tx_b, rx_b) = new_channel(me, 0);
            let scope = open_case_scope(me);
            let done = Arc::new(AtomicBool::new(false));
            let (held, finished) = (hold(rx_a), Arc::clone(&done));
            testing::spawn(me, false, move |member| {
                let got = receive_on(member, held.word());
                drop(held);
                assert!(
                    matches!(got, Some(Ok(_))),
                    "the member is let go after the case"
                );
                finished.store(true, Ordering::SeqCst);
            });
            assert!(
                receive_on(me, rx_b).is_none(),
                "the ending cancelled the receive"
            );
            close_ended_scope(me, scope);
            let status = property::end_case(me);
            *kept.lock() = Some((status, property::last_ending(me)));
            property::end(me);
            assert_eq!(send_on(me, tx_a, values::nil()), Some(Ok(values::nil())));
            yield_until(me, || done.load(Ordering::SeqCst));
            for word in [tx_a, tx_b, rx_a, rx_b] {
                release(word);
            }
            0
        })
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
        assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
        let blocked = "  blocked in channel::receive at <unknown location>";
        assert_eq!(
            seen.lock().take(),
            Some((
                property::status::ENDED,
                format!("all fibers are blocked\n{blocked}\n{blocked}")
            )),
            "at {threads} workers"
        );
        let probe = &runtime.shared.probe;
        assert_eq!(probe.confirmations.load(Ordering::SeqCst), 0);
        assert_eq!(probe.reports_of(key), 0, "the monitor judged a case");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2044, D-1971: a member that waits on the system keeps its case from a
/// deadlock while every other member waits for it: the case only idles, and
/// the wake from outside makes the member act and the case finish.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_member_waiting_on_io_keeps_the_case_from_a_deadlock() {
    let runtime = testing::tuned(2, false, true);
    let (stream, mut host_end) = pair();
    let slot: Arc<Mutex<Option<Watched>>> = Arc::default();
    let host = {
        let slot = Arc::clone(&slot);
        thread::spawn(move || {
            wait_until(|| slot.lock().is_some());
            let (handle, case) = slot.lock().clone().unwrap();
            wait_until(|| handle.armed(Direction::Read));
            thread::sleep(testing::scaled(Duration::from_millis(50)));
            assert_eq!(case.ending(), None, "a wait on the system is no deadlock");
            host_end.write_all(b"ping").unwrap();
            host_end
        })
    };
    let ended = in_a_case(&runtime, move |me| {
        let scope = open_case_scope(me);
        let (tx, rx) = new_channel(me, 0);
        let held = hold(tx);
        let watched = Arc::clone(&slot);
        testing::spawn(me, false, move |member| {
            let mut stream = stream;
            let shared = Arc::clone(member.sched.runtime().unwrap());
            let handle = Arc::new(IoHandle::register(&shared, &mut stream).unwrap());
            *watched.lock() = Some((Arc::clone(&handle), case_of(member)));
            let read = read_some(member, &handle, &mut stream).unwrap();
            handle.deregister(&mut stream);
            let word = values::int_word(i64::try_from(read.len()).unwrap());
            assert_eq!(send_on(member, held.word(), word), Some(Ok(values::nil())));
            drop(held);
        });
        let got = receive_on(me, rx);
        release(rx);
        release(tx);
        assert!(close_scope(me, scope));
        assert_eq!(got, Some(Ok(values::int_word(4))));
        u64::from(case_of(me).ending().is_some())
    });
    assert_eq!(ended, 0, "the case had no ending");
    drop(host.join().unwrap());
    runtime.shutdown();
}

/// One case of a new property on a root of a new group in `runtime`,
/// charging `domain`, whose `body` runs in the case's scope and must be
/// cut off by an ending of the case, so that the case's scope fails: the
/// status that `sys_case_end` gave and the text of the ending.
fn ended_case(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    body: impl FnOnce(&ExecCtx) + Send + 'static,
) -> (i64, String) {
    ended_case_with(runtime, domain, false, body)
}

/// [`ended_case`] in a case that renders its draws when `render` says so,
/// and so its world lines and the names of D-2085 and D-2198.
fn ended_case_with(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    render: bool,
    body: impl FnOnce(&ExecCtx) + Send + 'static,
) -> (i64, String) {
    let group = DetachedGroup::new();
    let config = detached_tests::config(domain);
    let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
    let kept = Arc::clone(&seen);
    let outcome = testing::start_root_in(runtime, &config, &group, move |me| {
        assert!(property::start(me) > 0);
        property::begin(me, Mode::Generate, Vec::new(), 0, render, true);
        let scope = open_case_scope(me);
        body(me);
        close_ended_scope(me, scope);
        let status = property::end_case(me);
        *kept.lock() = Some((status, property::last_ending(me)));
        property::end(me);
        0
    })
    .recv_timeout(testing::hang())
    .expect("the root fiber hung");
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    seen.lock().take().expect("the case ended")
}

/// D-858's line of a member blocked in `op`, with no location (no JIT
/// frames here).
fn blocked(op: &str) -> String {
    format!("  blocked in {op} at <unknown location>")
}

/// D-1838, D-2049, D-858, D-2052, D-2050: a member spawned into a scope of
/// the body and a detached member wait to receive from each other while
/// the body waits at the end of that scope. Nothing outside the case can
/// wake them, so the case ends as a deadlock whose text has one line per
/// fiber of the case, the detached one included, in D-858's order (here,
/// with no locations, by operation). The drain cancels both members. The
/// open case keeps the monitor away from its domain, so even an eager
/// monitor never surveys it. At one worker and at eight, with the
/// migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_deadlock_names_every_member_and_the_monitor_surveys_nothing() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned_detecting(threads, stress, true);
        runtime
            .shared
            .probe
            .eager_detection
            .store(true, Ordering::SeqCst);
        let domain = Domain::new();
        let key = Arc::as_ptr(&domain).addr();
        let cancelled = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&cancelled);
        let (status, ending) = ended_case(&runtime, &domain, move |me| {
            // Made in the case, which may use no channel from outside
            // (D-2055).
            let (tx_a, rx_a) = new_channel(me, 0);
            let (tx_b, rx_b) = new_channel(me, 0);
            let detached_ends = (hold(rx_b), hold(tx_a));
            let scoped_ends = (hold(rx_a), hold(tx_b));
            for word in [tx_a, tx_b, rx_a, rx_b] {
                release(word);
            }
            let in_detached = Arc::clone(&counted);
            detach(me, move |member| {
                let (rx, tx) = detached_ends;
                if receive_on(member, rx.word()).is_none() {
                    in_detached.fetch_add(1, Ordering::SeqCst);
                }
                drop((rx, tx));
                0
            });
            let user = open_scope(me);
            release(spawn_into(me, user, move |member| {
                let (rx, tx) = scoped_ends;
                if receive_on(member, rx.word()).is_none() {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                drop((rx, tx));
                0
            }));
            assert!(!close_scope(me, user), "the scope's end was cut off");
        });
        let at = format!("{threads} workers, stress {stress}");
        let receive = blocked("channel::receive");
        assert_eq!(status, property::status::ENDED, "{at}");
        assert_eq!(
            ending,
            format!(
                "all fibers are blocked\n{receive}\n{receive}\n{}",
                blocked("fiber::scope")
            ),
            "{at}"
        );
        assert_eq!(
            cancelled.load(Ordering::SeqCst),
            2,
            "{at}: the drain cancelled both"
        );
        // One survey may still start while the case opens, as
        // `case_an_open_case_keeps_the_monitor_from_its_domain` says: a look
        // that read the counts before the case opened and the root's state
        // after it parked. Its passes give up, so none confirms or reports.
        let probe = &runtime.shared.probe;
        let surveys = probe.surveys_of(key);
        assert!(surveys <= 1, "{at}: {surveys} surveys of the case's domain");
        assert_eq!(
            probe.confirmations.load(Ordering::SeqCst),
            0,
            "{at}: the monitor judged the case's domain"
        );
        assert_eq!(probe.reports_of(key), 0, "{at}");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{at}");
    }
}

/// D-1058, D-1838, D-2049: a sleep past D-891's cap arms no timer of the
/// case, so a case whose fibers all sleep that long or wait for each other
/// waits for nothing and ends as a deadlock with the line `blocked in
/// time::sleep`: the body alone, and a member beside the body that waits
/// at the end of the member's scope. At one worker and at eight, with the
/// migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_endless_sleep_ends_the_case_as_a_deadlock() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let alone = ended_case(&runtime, &domain, |me| {
            assert!(!sleep_for(me, i64::MAX), "the endless sleep returned");
        });
        assert_eq!(
            alone,
            (
                property::status::ENDED,
                format!("all fibers are blocked\n{}", blocked("time::sleep"))
            ),
            "{at}: alone"
        );
        let beside = ended_case(&runtime, &domain, |me| {
            let user = open_scope(me);
            release(spawn_into(me, user, |member| {
                assert!(!sleep_for(member, i64::MAX), "the endless sleep returned");
                0
            }));
            assert!(!close_scope(me, user), "the scope's end was cut off");
        });
        assert_eq!(
            beside,
            (
                property::status::ENDED,
                format!(
                    "all fibers are blocked\n{}\n{}",
                    blocked("fiber::scope"),
                    blocked("time::sleep")
                )
            ),
            "{at}: beside the body"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{at}");
    }
}

/// D-2058, D-2050: a cancellation of a scope outside the case, while two
/// members pass decisions, drains the case: no choice is recorded or
/// counted after it, and the case has no ending, so the property ends as
/// D-1985 says. The cancellation is a plain walk of the outer scope, as a
/// timed scope's firing is, which wakes the outer scope's fibers before it
/// marks the case's scope, so the case reads the whole chain of scopes.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_outside_cancellation_drains_the_case_with_no_ending() {
    let runtime = testing::tuned(2, false, true);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let passes = Arc::new(AtomicUsize::new(0));
    let seen: Arc<Mutex<Vec<Walked>>> = Arc::default();
    let ending: Arc<Mutex<Option<Option<case::Ending>>>> = Arc::default();
    let outcome = {
        let (passes, seen, ending) = (Arc::clone(&passes), Arc::clone(&seen), Arc::clone(&ending));
        testing::start_root_in(&runtime, &config, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().unwrap();
            let counted = Arc::clone(&passes);
            let child = spawn_into(me, outer, move |fiber| {
                assert!(property::start(fiber) > 0);
                property::begin_case(
                    fiber,
                    Mode::Generate,
                    Vec::new(),
                    Vec::new(),
                    7,
                    CaseFlags::default(),
                );
                let scope = open_case_scope(fiber);
                let case = case_of(fiber);
                let stop = Arc::new(AtomicBool::new(false));
                let done = Arc::new(AtomicBool::new(false));
                let (stopped, finished) = (Arc::clone(&stop), Arc::clone(&done));
                testing::spawn(fiber, false, move |member| {
                    while !stopped.load(Ordering::SeqCst) {
                        case_hooks::decide_here(member, "test::op");
                        testing::yield_turn(member);
                    }
                    finished.store(true, Ordering::SeqCst);
                });
                while !testing::entry_check(fiber) {
                    case_hooks::decide_here(fiber, "test::op");
                    counted.fetch_add(1, Ordering::SeqCst);
                    testing::yield_turn(fiber);
                }
                let frozen = case.walked();
                for _ in 0..20 {
                    case_hooks::decide_here(fiber, "test::op");
                    testing::yield_turn(fiber);
                }
                seen.lock().extend([frozen, case.walked()]);
                *ending.lock() = Some(case.ending());
                assert_eq!(case.seen().mode, case::CaseMode::Draining);
                stop.store(true, Ordering::SeqCst);
                yield_until(fiber, || done.load(Ordering::SeqCst));
                close_scope(fiber, scope);
                0
            });
            yield_until(me, || passes.load(Ordering::SeqCst) >= 20);
            cancel::cancel(&outer_state);
            drop(outer_state);
            // The body returns: its own cancellation is no failure (D-671).
            assert!(close_scope(me, outer));
            release(child);
            0
        })
        .recv_timeout(testing::hang())
        .expect("the root fiber hung")
    };
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    let seen = seen.lock().clone();
    let [(frozen, counted), (after, counted_after)] = seen.as_slice() else {
        panic!("the case read nothing: {seen:?}");
    };
    assert!(
        *counted >= 20,
        "{counted} decisions before the cancellation"
    );
    assert_eq!((frozen, counted), (after, counted_after), "the world froze");
    assert_eq!(*ending.lock(), Some(None), "no ending was recorded");
    runtime.shutdown();
}

/// D-2054: a decision while the acting fiber's draw is open has that fiber
/// as its only candidate, counted and unrecorded; once the draw ends the
/// same decision is a world choice again.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_decision_inside_a_draw_has_one_candidate() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        decision_inside_a_draw(&runtime);
        runtime.shutdown();
    }
}

/// One run of [`case_a_decision_inside_a_draw_has_one_candidate`].
fn decision_inside_a_draw(runtime: &Runtime) {
    let walked = in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(
            me,
            Mode::Strict,
            Vec::new(),
            vec![1],
            0,
            CaseFlags::default(),
        );
        let case = case_of(me);
        let ran = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&ran);
        testing::spawn(me, false, move |_| seen.store(true, Ordering::SeqCst));
        assert!(property::draw_begin(me) >= 0);
        assert!(
            !case_hooks::decide_here(me, "test::op"),
            "the draw keeps the turn"
        );
        assert!(!ran.load(Ordering::SeqCst));
        assert_eq!(case.walked(), (Vec::new(), 1), "counted, not recorded");
        property::draw_end(me, String::new(), String::new());
        assert!(
            case_hooks::decide_here(me, "test::op"),
            "the world picks the member"
        );
        assert!(ran.load(Ordering::SeqCst));
        let (record, _) = case.walked();
        u64::from(record == [1])
    });
    assert_eq!(walked, 1, "one choice recorded, 1");
}

/// The worker counts and stress modes of the tests that claim that a
/// member never runs (finding 19): one worker, then eight, each with the
/// migration stress mode off and on.
fn worker_counts() -> impl Iterator<Item = (usize, bool)> {
    [1, WORKERS]
        .into_iter()
        .flat_map(|threads| STRESS.map(|stress| (threads, stress)))
}

/// D-2029, D-2033, D-2066, D-2067, D-2071: a rendered case writes one world
/// line per recorded choice that is not 0, in the order made: a switch at a
/// kernel's entry, a switch at a fiber's end, and a select's arm, counted
/// among all arms from 1. A fiber's first mention adds where it was
/// spawned, and fiber 1 never has one. At `yield_now` the yielding fiber is
/// the last candidate.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_world_lines_name_the_choices_of_a_rendered_case() {
    let runtime = testing::tuned(2, false, true);
    let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(&runtime, move |me| {
        property::end_case(me);
        property::begin_case(
            me,
            Mode::Strict,
            Vec::new(),
            vec![2, 1, 0, 1, 0],
            0,
            RENDERED,
        );
        let order: Arc<Mutex<Vec<u32>>> = Arc::default();
        for number in [2, 3] {
            let order = Arc::clone(&order);
            testing::spawn(me, false, move |member| {
                order.lock().push(number);
                if number == 2 {
                    assert!(!case_hooks::decide_here(member, "test::second"), "0 stays");
                }
            });
        }
        assert!(
            case_hooks::decide_here(me, "test::op"),
            "choice 2 picks fiber 3"
        );
        assert_eq!(*order.lock(), [3, 2]);
        assert_eq!(
            case_hooks::decide_arm(me, &[0, 2], 3),
            1,
            "the second ready arm"
        );
        assert!(
            !case_hooks::decide_yield(me),
            "alone, the yielding fiber goes on"
        );
        property::end_case(me);
        *kept.lock() = (property::last_world_lines(me), property::last_world(me));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let unknown = "<unknown location>";
    let (lines, world) = seen.lock().clone();
    assert_eq!(
        lines,
        format!(
            "  switch at {unknown} in test::op: fiber 3 acts (spawned at {unknown})\n  \
             switch at the end of fiber 3: fiber 2 acts (spawned at {unknown})\n  \
             select at {unknown}: arm 3 of 3\n"
        )
    );
    assert_eq!(world, [2, 1, 0, 1]);
    runtime.shutdown();
}

/// D-2033: at `yield_now` the yielding fiber is the last candidate, so
/// choice 0 picks another member and a lone fiber goes on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_yield_puts_the_yielding_fiber_last() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        yield_puts_the_yielder_last(&runtime);
        runtime.shutdown();
    }
}

/// One run of [`case_a_yield_puts_the_yielding_fiber_last`].
fn yield_puts_the_yielder_last(runtime: &Runtime) {
    let picked = in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(
            me,
            Mode::Strict,
            Vec::new(),
            vec![0],
            0,
            CaseFlags::default(),
        );
        let ran = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&ran);
        testing::spawn(me, false, move |_| seen.store(true, Ordering::SeqCst));
        assert!(
            case_hooks::decide_yield(me),
            "choice 0 yields to the member"
        );
        assert!(ran.load(Ordering::SeqCst));
        assert!(!case_hooks::decide_yield(me), "alone, it goes on");
        u64::from(ran.load(Ordering::SeqCst))
    });
    assert_eq!(picked, 1);
}

/// D-2058, D-2049, review finding 13: a cancellation from outside the case
/// races the deadlock of its two members, at eight workers, with the
/// migration stress mode off and on. Whichever comes first, the case's
/// fibers give up their waits, nothing hangs, and the case keeps either no
/// ending or the deadlock, never another one.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_outside_cancellation_races_a_deadlock() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        for round in 0..24_usize {
            let domain = Domain::new();
            let group = DetachedGroup::new();
            let config = detached_tests::config(&domain);
            let ending: Arc<Mutex<Option<CaseRef>>> = Arc::default();
            let kept = Arc::clone(&ending);
            let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
                let outer = open_scope(me);
                let senders = Senders::default();
                let given = Arc::clone(&senders);
                let done = Arc::new(AtomicBool::new(false));
                let begun = Arc::new(AtomicBool::new(false));
                let (finished, started) = (Arc::clone(&done), Arc::clone(&begun));
                let child = spawn_into(me, outer, move |fiber| {
                    assert!(property::start(fiber) > 0);
                    property::begin(fiber, Mode::Generate, Vec::new(), 0, false, true);
                    let (held_a, held_b) = channels_in_case(fiber, &given);
                    let scope = open_case_scope(fiber);
                    *kept.lock() = Some(case_of(fiber));
                    testing::spawn(fiber, false, move |member| {
                        let got = receive_on(member, held_a.word());
                        drop(held_a);
                        assert!(matches!(got, Some(Ok(_))));
                        finished.store(true, Ordering::SeqCst);
                    });
                    started.store(true, Ordering::SeqCst);
                    assert!(receive_on(fiber, held_b.word()).is_none());
                    drop(held_b);
                    let returned = close_scope(fiber, scope);
                    if !detached_tests::unwinding(fiber) {
                        assert!(!returned);
                        // SAFETY: the running fiber's context, right after
                        // a failed close.
                        release(unsafe { cheby_fiber_take_failure(ctx_of(fiber)) });
                        property::end_case(fiber);
                        property::end(fiber);
                    }
                    0
                });
                // The cancellation comes once the case has begun, so that
                // its function runs, and then after a few yields.
                yield_until(me, || begun.load(Ordering::SeqCst));
                for _ in 0..round % 6 {
                    park(me, AfterSwitch::Requeue);
                }
                // SAFETY: the running fiber's context and a live scope.
                unsafe { cheby_fiber_sys_cancel(ctx_of(me), outer) };
                close_scope(me, outer);
                release(child);
                let (tx_a, tx_b) = senders.lock().take().expect("the case made its channels");
                assert_eq!(
                    send_on(me, tx_a.word(), values::nil()),
                    Some(Ok(values::nil()))
                );
                yield_until(me, || done.load(Ordering::SeqCst));
                drop((tx_a, tx_b));
                0
            })
            .recv_timeout(testing::hang())
            .expect("the root fiber hung");
            assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
            let case = ending.lock().take().expect("the case began");
            match case.ending() {
                None | Some(case::Ending::Deadlock(_)) => {}
                Some(other) => panic!("round {round}: the case ended with {other:?}"),
            }
            assert_eq!(domain.live_objects(), 0, "round {round}");
        }
        runtime.shutdown();
    }
}

/// How the ending at a pick comes, for
/// [`case_an_ending_at_a_pick_cancels_before_the_turn_passes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickEnding {
    /// The last of four fibers parks in a channel's wait (D-1838).
    Deadlock,
    /// The body parks with three members held, at decision 100,001
    /// (D-1805, D-2037).
    Limit,
}

/// D-2050, D-1838, D-2037: an ending that a pick records cancels the case's
/// scope before any fiber acts again, and only then does the turn go to the
/// first candidate in spawn order: the body's fiber, which finds its
/// receive cancelled, and then members 2, 3 and 4 in turn. For a deadlock
/// judged when the last of four fibers parks, and for the limit reached at
/// the pick of the body's park while three members are held. At eight
/// workers, with the migration stress mode off and on, so that a member
/// placed before the cancellation would run first. The members are made
/// with `testing::spawn`, outside the case's scope, so that the
/// cancellation reaches only the body's fiber.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_ending_at_a_pick_cancels_before_the_turn_passes() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        for ending in [PickEnding::Deadlock, PickEnding::Limit] {
            for round in 0..8 {
                let (order, recorded) = ending_at_a_pick(&runtime, ending);
                let at = format!("{ending:?}, stress {stress}, round {round}");
                assert_eq!(order, [1, 2, 3, 4], "{at}: the order the fibers acted in");
                match (ending, recorded) {
                    (PickEnding::Deadlock, Some(case::Ending::Deadlock(text))) => {
                        assert_eq!(text.lines().count(), 5, "{at}: {text}");
                    }
                    (PickEnding::Limit, Some(case::Ending::Limit)) => {}
                    (_, other) => panic!("{at}: the case ended with {other:?}"),
                }
            }
        }
        runtime.shutdown();
    }
}

/// One case of [`case_an_ending_at_a_pick_cancels_before_the_turn_passes`]:
/// the order in which its fibers acted after the ending, the body's as 1
/// when its receive was cancelled, and the case's ending.
fn ending_at_a_pick(runtime: &Runtime, ending: PickEnding) -> (Vec<u32>, Option<case::Ending>) {
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let order: Arc<Mutex<Vec<u32>>> = Arc::default();
    let kept: Arc<Mutex<Option<case::Ending>>> = Arc::default();
    let (seen, ended) = (Arc::clone(&order), Arc::clone(&kept));
    let outcome = testing::start_root_in(runtime, &config, &group, move |me| {
        assert!(property::start(me) > 0);
        property::begin_case(
            me,
            Mode::Lenient,
            Vec::new(),
            Vec::new(),
            0,
            CaseFlags::default(),
        );
        // Made in the case (D-2055); channel::new is no decision point.
        let channels: Vec<(Word, Word)> = (0..4).map(|_| new_channel(me, 0)).collect();
        let scope = open_case_scope(me);
        let case = case_of(me);
        let done = Arc::new(AtomicUsize::new(0));
        for (number, &(_, rx)) in (2_u32..).zip(channels.iter().skip(1)) {
            let (order, done, held) = (Arc::clone(&seen), Arc::clone(&done), hold(rx));
            testing::spawn(me, false, move |member| {
                if ending == PickEnding::Deadlock {
                    let got = receive_on(member, held.word());
                    assert!(matches!(got, Some(Ok(_))), "fiber {number} is let go");
                }
                drop(held);
                order.lock().push(number);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        if ending == PickEnding::Limit {
            for _ in 0..case::MAX_DECISIONS {
                case.decide_now(1);
            }
        }
        let got = receive_on(me, channels[0].1);
        seen.lock().push(u32::from(got.is_none()));
        close_ended_scope(me, scope);
        if ending == PickEnding::Deadlock {
            for &(tx, _) in channels.iter().skip(1) {
                assert_eq!(send_on(me, tx, values::nil()), Some(Ok(values::nil())));
            }
        }
        yield_until(me, || done.load(Ordering::SeqCst) == 3);
        *ended.lock() = case.ending();
        property::end_case(me);
        property::end(me);
        for (tx, rx) in channels {
            release(tx);
            release(rx);
        }
        0
    })
    .recv_timeout(testing::hang())
    .expect("the root fiber hung");
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    assert_eq!(domain.live_objects(), 0);
    let order = order.lock().clone();
    (order, kept.lock().take())
}

/// D-2050, D-1838, D-2040: [`case_an_ending_at_a_pick_cancels_before_the_turn_passes`]
/// with its three members spawned into the case's scope, as
/// `fiber::spawn` spawns them (WC's note): the deadlock judged when the
/// last of the four fibers parks cancels the case's scope, which reaches
/// every member's wait, and only then does the turn go to the first
/// candidate in spawn order: the body's fiber, which finds its receive
/// cancelled, and then members 2, 3 and 4, each of which finds its own
/// receive cancelled. The scope's close then waits for the members, so the
/// body sends nothing to let them go. At eight workers, with the migration
/// stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_an_ending_at_a_pick_cancels_members_of_the_case_scope_before_the_turn_passes() {
    for stress in STRESS {
        let runtime = testing::tuned(WORKERS, stress, true);
        for round in 0..8 {
            let (order, recorded) = deadlock_at_a_pick_in_the_scope(&runtime);
            let at = format!("stress {stress}, round {round}");
            assert_eq!(order, [1, 2, 3, 4], "{at}: the order the fibers acted in");
            match recorded {
                Some(case::Ending::Deadlock(text)) => {
                    assert_eq!(text.lines().count(), 5, "{at}: {text}");
                }
                other => panic!("{at}: the case ended with {other:?}"),
            }
        }
        runtime.shutdown();
    }
}

/// One case of
/// [`case_an_ending_at_a_pick_cancels_members_of_the_case_scope_before_the_turn_passes`]:
/// the order in which its fibers acted after the ending, each as its
/// number when its receive was cancelled and as 0 otherwise, and the
/// case's ending.
fn deadlock_at_a_pick_in_the_scope(runtime: &Runtime) -> (Vec<u32>, Option<case::Ending>) {
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let config = detached_tests::config(&domain);
    let order: Arc<Mutex<Vec<u32>>> = Arc::default();
    let kept: Arc<Mutex<Option<case::Ending>>> = Arc::default();
    let (seen, ended) = (Arc::clone(&order), Arc::clone(&kept));
    let outcome = testing::start_root_in(runtime, &config, &group, move |me| {
        assert!(property::start(me) > 0);
        property::begin_case(
            me,
            Mode::Lenient,
            Vec::new(),
            Vec::new(),
            0,
            CaseFlags::default(),
        );
        // Made in the case (D-2055); channel::new is no decision point.
        let channels: Vec<(Word, Word)> = (0..4).map(|_| new_channel(me, 0)).collect();
        let scope = open_case_scope(me);
        let case = case_of(me);
        let fibers: Vec<Word> = (2_u32..)
            .zip(channels.iter().skip(1))
            .map(|(number, &(_, rx))| {
                let (order, held) = (Arc::clone(&seen), hold(rx));
                spawn_into(me, scope, move |member| {
                    let got = receive_on(member, held.word());
                    drop(held);
                    order.lock().push(if got.is_none() { number } else { 0 });
                    0
                })
            })
            .collect();
        let got = receive_on(me, channels[0].1);
        seen.lock().push(u32::from(got.is_none()));
        close_ended_scope(me, scope);
        *ended.lock() = case.ending();
        property::end_case(me);
        property::end(me);
        for fiber in fibers {
            release(fiber);
        }
        for (tx, rx) in channels {
            release(tx);
            release(rx);
        }
        0
    })
    .recv_timeout(testing::hang())
    .expect("the root fiber hung");
    assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
    assert_eq!(domain.live_objects(), 0);
    let order = order.lock().clone();
    (order, kept.lock().take())
}

/// What [`case_a_draining_case_judges_no_deadlock`] reads of its idle case:
/// the members, the acting one, the mode and the ending.
type Idle = (Members, Option<u32>, case::CaseMode, Option<case::Ending>);

/// D-2050, D-2058: a case that drains judges no deadlock: drained with no
/// ending, as a cancellation from outside drains it, its two fibers park
/// in channel waits with nothing held and no wait on the system, and the
/// case only idles, with no ending. Wakes from outside the case then make
/// its fibers act, and the case finishes.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_draining_case_judges_no_deadlock() {
    for threads in [1, WORKERS] {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let config = detached_tests::config(&domain);
        let seen: Arc<Mutex<Option<Idle>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
            let scope = open_scope(me);
            let senders = Senders::default();
            let given = Arc::clone(&senders);
            let slot: Arc<Mutex<Option<CaseRef>>> = Arc::default();
            let watched = Arc::clone(&slot);
            let child = spawn_into(me, scope, move |fiber| {
                assert!(property::start(fiber) > 0);
                property::begin(fiber, Mode::Generate, Vec::new(), 0, false, true);
                let (held_a, held_b) = channels_in_case(fiber, &given);
                let case = case_of(fiber);
                case.drain_now();
                *watched.lock() = Some(case);
                let done = Arc::new(AtomicBool::new(false));
                let finished = Arc::clone(&done);
                testing::spawn(fiber, false, move |member| {
                    assert!(matches!(receive_on(member, held_a.word()), Some(Ok(_))));
                    drop(held_a);
                    finished.store(true, Ordering::SeqCst);
                });
                assert!(matches!(receive_on(fiber, held_b.word()), Some(Ok(_))));
                drop(held_b);
                yield_until(fiber, || done.load(Ordering::SeqCst));
                property::end_case(fiber);
                property::end(fiber);
                0
            });
            let idle = |case: &CaseRef| {
                let seen = case.seen();
                seen.acting.is_none()
                    && seen.members.len() == 2
                    && seen
                        .members
                        .iter()
                        .all(|&(_, phase)| phase == Phase::Waiting)
            };
            yield_until(me, || slot.lock().as_ref().is_some_and(idle));
            let case = slot.lock().clone().unwrap();
            let state = case.seen();
            *kept.lock() = Some((state.members, state.acting, state.mode, case.ending()));
            let (tx_a, tx_b) = senders.lock().take().expect("the case made its channels");
            for tx in [&tx_a, &tx_b] {
                assert_eq!(
                    send_on(me, tx.word(), values::nil()),
                    Some(Ok(values::nil()))
                );
            }
            assert!(close_scope(me, scope));
            release(child);
            drop((tx_a, tx_b));
            0
        })
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
        assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
        assert_eq!(
            seen.lock().take(),
            Some((
                vec![(1, Phase::Waiting), (2, Phase::Waiting)],
                None,
                case::CaseMode::Draining,
                None
            )),
            "at {threads} workers"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2029, D-2033, D-2066, D-2071: the world line of a pick at a park
/// names the wait's operation and its place; a pick at a wait with no
/// site, a test mailbox's, records its choice and writes no line; and a
/// `yield_now` whose choice keeps the yielding fiber names that fiber as
/// the one that acts. Choices of 0 write nothing.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_world_lines_name_a_park_and_a_yield_that_stays() {
    let runtime = testing::tuned(2, false, true);
    let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(&runtime, move |me| {
        property::end_case(me);
        property::begin_case(
            me,
            Mode::Strict,
            Vec::new(),
            vec![0, 1, 0, 1, 0, 1],
            0,
            RENDERED,
        );
        let (tx, rx) = new_channel(me, 0);
        let mailbox = Arc::new(Mailbox::default());
        let done = Arc::new(AtomicUsize::new(0));
        {
            // Fiber 2 wakes fiber 3, then ends.
            let (mailbox, done) = (Arc::clone(&mailbox), Arc::clone(&done));
            testing::spawn(me, false, move |_| {
                mailbox.send(1, true);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        {
            // Fiber 3 gives the body its value, then waits with no site.
            let (mailbox, done, held) = (Arc::clone(&mailbox), Arc::clone(&done), hold(tx));
            testing::spawn(me, false, move |member| {
                assert_eq!(
                    send_on(member, held.word(), values::nil()),
                    Some(Ok(values::nil()))
                );
                drop(held);
                assert_eq!(mailbox.receive(member), 1);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        // The receive's own decision keeps the body (choice 0, D-2043); the
        // pick at its park takes fiber 3 (choice 1), whose send keeps it
        // (choice 0); at fiber 3's wait fiber 2 (choice 1, no line); at
        // fiber 2's end the body (choice 0).
        assert_eq!(receive_on(me, rx), Some(Ok(values::nil())));
        assert_eq!(
            done.load(Ordering::SeqCst),
            1,
            "fiber 2 acted, fiber 3 waits"
        );
        assert!(
            !case_hooks::decide_yield(me),
            "choice 1 keeps the yielding fiber"
        );
        yield_until(me, || done.load(Ordering::SeqCst) == 2);
        release(tx);
        release(rx);
        property::end_case(me);
        *kept.lock() = (property::last_world_lines(me), property::last_world(me));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let unknown = "<unknown location>";
    let (lines, world) = seen.lock().clone();
    assert_eq!(
        lines,
        format!(
            "  switch at {unknown} in channel::receive: fiber 3 acts (spawned at {unknown})\n  \
             switch at {unknown} in fiber::yield_now: fiber 1 acts\n"
        )
    );
    assert_eq!(world, [0, 1, 0, 1, 0, 1]);
    runtime.shutdown();
}

/// D-2093, D-2091, D-2029: `channel::sys_receive_for` names its decision
/// for the function of its code, as `log::named` maps it: `log::capture`
/// for 17, with which `log::capture` reads its records back, a log
/// function for codes 1 to 16, and the kernel's own `channel::receive` for
/// 0. The body's receive decides with a member queued beside it, and the
/// world's first choice, 1, switches to the member there, so the rendered
/// case writes D-2029's line with that name. The member's send then keeps
/// it (choice 0), and at its end the body takes the buffered value.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_named_receive_names_its_decision_in_a_world_line() {
    for (code, name) in [
        (17, "log::capture"),
        (1, "log::info"),
        (0, "channel::receive"),
    ] {
        let runtime = testing::tuned(2, false, true);
        let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
        let kept = Arc::clone(&seen);
        in_a_case(&runtime, move |me| {
            property::end_case(me);
            property::begin_case(me, Mode::Strict, Vec::new(), vec![1, 0], 0, RENDERED);
            let (tx, rx) = new_channel(me, 1);
            let held = hold(tx);
            release(tx);
            testing::spawn(me, false, move |member| {
                assert_eq!(
                    send_on(member, held.word(), values::nil()),
                    Some(Ok(values::nil()))
                );
                drop(held);
            });
            // SAFETY: the running fiber's context and a live `Receiver`,
            // borrowed.
            let word = unsafe { cheby_channel_sys_receive_for(ctx_of(me), rx, code) };
            assert!(!detached_tests::unwinding(me), "the receive raised");
            // SAFETY: an owned, live `Result`, read before it is released.
            let got = unsafe { values::read_result(word) };
            assert_eq!(got, Ok(values::nil()), "the buffered value");
            release(word);
            release(rx);
            property::end_case(me);
            *kept.lock() = (property::last_world_lines(me), property::last_world(me));
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            0
        });
        let unknown = "<unknown location>";
        let (lines, world) = seen.lock().clone();
        assert_eq!(
            lines,
            format!("  switch at {unknown} in {name}: fiber 2 acts (spawned at {unknown})\n"),
            "code {code}"
        );
        assert_eq!(world, [1, 0], "code {code}");
        runtime.shutdown();
    }
}

/// D-2074, D-2065, D-2029: a member that waits for a handle's lock that
/// another fiber of its case holds passes the case's turn on, and when the
/// pick at that wait is not the first option, the rendered case writes
/// D-2029's line with the operation of the member's decision at the
/// kernel's entry and the place of its call, as a wait on a channel does.
/// No deadlock reads that site: the waiter has no wait site of its own.
/// At one worker and at eight, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_wait_for_a_handles_lock_names_its_operation_in_a_world_line() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
        let kept = Arc::clone(&seen);
        in_a_case(&runtime, move |me| {
            property::end_case(me);
            property::begin_case(me, Mode::Strict, Vec::new(), vec![0, 0, 1, 0], 0, RENDERED);
            let turn = Arc::new(Turn::new());
            let guard = turn.take(me).unwrap();
            let mailbox = Arc::new(Mailbox::default());
            let done = Arc::new(AtomicUsize::new(0));
            {
                // Fiber 2 decides, then waits for the lock the body holds.
                let (turn, done) = (Arc::clone(&turn), Arc::clone(&done));
                testing::spawn(me, false, move |waiter| {
                    assert!(
                        !case_hooks::decide_here(waiter, "test::lock"),
                        "choice 0 stays"
                    );
                    let taken = turn.take(waiter).unwrap();
                    drop(taken);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            {
                let done = Arc::clone(&done);
                testing::spawn(me, false, move |_| {
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            {
                // Fiber 4 wakes the body, then ends.
                let (mailbox, done) = (Arc::clone(&mailbox), Arc::clone(&done));
                testing::spawn(me, false, move |_| {
                    mailbox.send(1, true);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            // The pick at the body's wait takes fiber 2 (choice 0), whose
            // decision keeps it (choice 0); the pick at its wait for the
            // lock takes fiber 4 (choice 1, the line), the pick at fiber
            // 4's end the body (choice 0), and the pick at fiber 2's end,
            // once it took the lock, the body (choice 0).
            assert_eq!(mailbox.receive(me), 1);
            drop(guard);
            yield_until(me, || done.load(Ordering::SeqCst) == 3);
            property::end_case(me);
            *kept.lock() = (property::last_world_lines(me), property::last_world(me));
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            0
        });
        let unknown = "<unknown location>";
        let (lines, world) = seen.lock().clone();
        let at = format!("{threads} workers, stress {stress}");
        assert_eq!(
            lines,
            format!("  switch at {unknown} in test::lock: fiber 4 acts (spawned at {unknown})\n"),
            "{at}"
        );
        assert_eq!(world, [0, 0, 1, 0, 0], "{at}");
        runtime.shutdown();
    }
}

/// D-2029, D-2074, D-2079: a member that waits on the system, here an IO
/// wait on a socket, publishes a switch site for the whole wait, so the
/// pick that passes the case's turn on from that wait, when it is not the
/// first option, writes D-2029's line with the operation of the member's
/// last decision and the place of its call, as a wait for a handle's lock
/// does. Without the site the pick would write no line. At one worker and
/// at eight, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_wait_on_the_system_names_its_operation_in_a_world_line() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let (mut stream, mut host_end) = pair();
        let (case_tx, case_rx) = mpsc::channel::<CaseRef>();
        // The host writes only once the body has its message: the pick at
        // fiber 2's park is over by then, so no wake of fiber 2 joins it.
        let received = Arc::new(AtomicBool::new(false));
        let host = {
            let received = Arc::clone(&received);
            thread::spawn(move || {
                let case = case_rx.recv_timeout(testing::hang()).unwrap();
                wait_until(|| received.load(Ordering::SeqCst) && case.external_waits() == 1);
                host_end.write_all(b"ping").unwrap();
                host_end
            })
        };
        let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
        let kept = Arc::clone(&seen);
        in_a_case(&runtime, move |me| {
            property::end_case(me);
            property::begin_case(me, Mode::Strict, Vec::new(), vec![0, 0, 1, 0], 0, RENDERED);
            case_tx.send(case_of(me)).unwrap();
            let shared = Arc::clone(me.sched.runtime().unwrap());
            let handle = Arc::new(IoHandle::register(&shared, &mut stream).unwrap());
            let mailbox = Arc::new(Mailbox::default());
            let done = Arc::new(AtomicUsize::new(0));
            {
                // Fiber 2 decides, then waits on the socket.
                let (handle, done) = (Arc::clone(&handle), Arc::clone(&done));
                testing::spawn(me, false, move |waiter| {
                    assert!(
                        !case_hooks::decide_here(waiter, "test::read"),
                        "choice 0 stays"
                    );
                    let got = read_some(waiter, &handle, &mut stream).unwrap();
                    assert_eq!(got, b"ping");
                    handle.deregister(&mut stream);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            {
                let done = Arc::clone(&done);
                testing::spawn(me, false, move |_| {
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            {
                // Fiber 4 wakes the body, then ends.
                let (mailbox, done) = (Arc::clone(&mailbox), Arc::clone(&done));
                testing::spawn(me, false, move |_| {
                    mailbox.send(1, true);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
            // The pick at the body's wait takes fiber 2 (choice 0), whose
            // decision keeps it (choice 0); the pick at its wait on the
            // socket takes fiber 4 (choice 1, the line), and every later
            // pick takes its first option, which writes no line.
            assert_eq!(mailbox.receive(me), 1);
            received.store(true, Ordering::SeqCst);
            yield_until(me, || done.load(Ordering::SeqCst) == 3);
            property::end_case(me);
            *kept.lock() = (property::last_world_lines(me), property::last_world(me));
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            0
        });
        drop(host.join().unwrap());
        let unknown = "<unknown location>";
        let (lines, world) = seen.lock().clone();
        let at = format!("{threads} workers, stress {stress}");
        assert_eq!(
            lines,
            format!("  switch at {unknown} in test::read: fiber 4 acts (spawned at {unknown})\n"),
            "{at}"
        );
        assert_eq!(world.get(..3), Some(&[0, 0, 1][..]), "{at}: {world:?}");
        runtime.shutdown();
    }
}

/// `time::sleep`'s kernel for `seconds` on the running fiber `me`; false
/// when it raised.
fn sleep_for(me: &ExecCtx, seconds: i64) -> bool {
    // SAFETY: the running fiber's context.
    unsafe { crate::time::cheby_time_sys_sleep(ctx_of(me), seconds, 0) };
    !detached_tests::unwinding(me)
}

/// What one run of [`timers_wake`] reads: the fibers in the order they
/// woke from their sleeps, the decisions counted from the last fiber's
/// sleep to the first of them acting, the world lines and the world.
type Woken = (Vec<u32>, u64, String, Vec<i64>);

/// One run of [`case_the_fiber_after_the_timers_is_a_decision`]: the body
/// spawns fibers 2, 3, … in turn, which sleep for the seconds of
/// `sleeps`, in that order, the last one parking last, and sleeps for
/// five itself, in a rendered case that replays `world` leniently.
fn timers_wake(runtime: &Runtime, sleeps: &[i64], world: Vec<i64>) -> Woken {
    timers_wake_with(runtime, sleeps, world, RENDERED)
}

/// [`timers_wake`] in a case of `flags`.
fn timers_wake_with(runtime: &Runtime, sleeps: &[i64], world: Vec<i64>, flags: CaseFlags) -> Woken {
    let seen: Arc<Mutex<Option<Woken>>> = Arc::default();
    let kept = Arc::clone(&seen);
    let sleeps = sleeps.to_vec();
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, flags);
        let case = case_of(me);
        let order: Arc<Mutex<Vec<(u32, u64)>>> = Arc::default();
        let before = Arc::new(AtomicUsize::new(0));
        let last = u32::try_from(sleeps.len()).unwrap().saturating_add(1);
        for (number, seconds) in (2..).zip(sleeps) {
            let (order, before, case) = (Arc::clone(&order), Arc::clone(&before), case.clone());
            testing::spawn(me, false, move |member| {
                let counted = case.walked().1;
                if number == last {
                    before.store(usize::try_from(counted).unwrap(), Ordering::SeqCst);
                }
                assert!(sleep_for(member, seconds), "the sleep raised");
                order.lock().push((number, case.walked().1));
            });
        }
        assert!(sleep_for(me, 5), "the body's sleep raised");
        let order = order.lock().clone();
        let first = order.first().map_or(0, |&(_, counted)| counted);
        let from = u64::try_from(before.load(Ordering::SeqCst)).unwrap();
        property::end_case(me);
        *kept.lock() = Some((
            order.iter().map(|&(number, _)| number).collect(),
            first.checked_sub(from).unwrap(),
            property::last_world_lines(me),
            property::last_world(me),
        ));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let woken = seen.lock().take();
    woken.expect("the case read nothing")
}

/// D-2079, D-2045, D-2044, D-2029: when the timers that fire at an idle
/// wake two fibers, the one that acts next is a decision among them in
/// D-2044's order, the fiber that acted last first, then spawn order:
/// recorded, counted, and named in a rendered case by `switch after the
/// timers at <place>: fiber <m> acts`, the place being fiber m's wait, when
/// it is not the first. With fibers 2 and 3 woken, fiber 3 parked last, so
/// choice 0 wakes it first and choice 1 fiber 2. With fibers 2 and 3 woken
/// and fiber 4, which parked last, still asleep, choice 0 wakes fiber 2
/// first and choice 1 fiber 3. A firing that wakes one fiber decides
/// nothing: from the last fiber's sleep to the first fiber acting after
/// the firing, the case counts the sleep's decision and the firing's, or
/// the sleep's only. With two fibers the world's first three choices are
/// the body's sleep, its wait and fiber 2's sleep; with three, the first
/// five are the body's sleep and wait, fiber 2's sleep and wait, and fiber
/// 3's sleep. At one worker and at eight, with the migration stress mode
/// off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_the_fiber_after_the_timers_is_a_decision() {
    let unknown = "<unknown location>";
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let line = |fiber: u32| {
            format!(
                "  switch after the timers at {unknown}: fiber {fiber} acts (spawned at {unknown})\n"
            )
        };
        assert_eq!(
            timers_wake(&runtime, &[1, 1], Vec::new()),
            (vec![3, 2], 2, String::new(), vec![0, 0, 0, 0]),
            "{at}: choice 0, the last actor woken"
        );
        assert_eq!(
            timers_wake(&runtime, &[1, 1], vec![0, 0, 0, 1]),
            (vec![2, 3], 2, line(2), vec![0, 0, 0, 1]),
            "{at}: choice 1, the last actor woken"
        );
        assert_eq!(
            timers_wake(&runtime, &[1, 1, 2], Vec::new()),
            (vec![2, 3, 4], 2, String::new(), vec![0, 0, 0, 0, 0, 0]),
            "{at}: choice 0, the last actor asleep"
        );
        assert_eq!(
            timers_wake(&runtime, &[1, 1, 2], vec![0, 0, 0, 0, 0, 1]),
            (vec![3, 2, 4], 2, line(3), vec![0, 0, 0, 0, 0, 1]),
            "{at}: choice 1, the last actor asleep"
        );
        assert_eq!(
            timers_wake(&runtime, &[1, 2], vec![0, 0, 0, 1]),
            (vec![2, 3], 1, String::new(), vec![0, 0, 0]),
            "{at}: one fiber woken"
        );
        runtime.shutdown();
    }
}

/// A timer of [`case_a_wake_by_the_system_joins_the_firings_decision`]: it
/// wakes the member that waits at `mailbox`, then writes to `host_end` and
/// waits on the host until the system has woken fiber 2, which reads there.
struct WakesTwo {
    case: CaseRef,
    mailbox: Arc<Mailbox>,
    host_end: Mutex<TcpStream>,
}

impl TimerTarget for WakesTwo {
    fn fire(&self) {
        self.mailbox.send(1, false);
        self.host_end.lock().write_all(b"ping").unwrap();
        wait_until(|| self.case.seen().members.contains(&(2, Phase::Held)));
    }
}

/// What [`system_wake`] saw: the fibers in the order they acted after the
/// firing, the world lines and the world.
type SystemWake = (Vec<u32>, String, Vec<i64>);

/// One run of [`case_a_wake_by_the_system_joins_the_firings_decision`],
/// replaying `world` leniently.
fn system_wake(runtime: &Runtime, world: Vec<i64>) -> SystemWake {
    let (mut stream, host_end) = pair();
    let seen: Arc<Mutex<SystemWake>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, RENDERED);
        let case = case_of(me);
        let shared = Arc::clone(me.sched.runtime().unwrap());
        let handle = Arc::new(IoHandle::register(&shared, &mut stream).unwrap());
        let order: Arc<Mutex<Vec<u32>>> = Arc::default();
        let (mailbox, done) = (Arc::new(Mailbox::default()), Arc::new(Mailbox::default()));
        let ends = |number: u32| {
            let (order, done) = (Arc::clone(&order), Arc::clone(&done));
            move || {
                let last = {
                    let mut order = order.lock();
                    order.push(number);
                    order.len() == 2
                };
                if last {
                    done.send(1, true);
                }
            }
        };
        {
            // Fiber 2 waits on the system.
            let end = ends(2);
            testing::spawn(me, false, move |reader| {
                assert_eq!(read_some(reader, &handle, &mut stream).unwrap(), b"ping");
                handle.deregister(&mut stream);
                end();
            });
        }
        {
            // Fiber 3 waits for the timer.
            let (end, mailbox) = (ends(3), Arc::clone(&mailbox));
            testing::spawn(me, false, move |sleeper| {
                assert_eq!(mailbox.receive(sleeper), 1);
                end();
            });
        }
        let target = Arc::new(WakesTwo {
            case: case.clone(),
            mailbox,
            host_end: Mutex::new(host_end),
        });
        let timer = case.arm_nanos(1_000_000, target, WaitOp::Sleep);
        assert_eq!(done.receive(me), 1);
        drop(timer);
        let order = order.lock().clone();
        property::end_case(me);
        *kept.lock() = (
            order,
            property::last_world_lines(me),
            property::last_world(me),
        );
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    std::mem::take(&mut *seen.lock())
}

/// D-2086, D-2079: a fiber that the system wakes while the case fires its
/// timers is a candidate of the decision after the firing. The timer wakes
/// fiber 3 alone, which would decide nothing, and fiber 2's socket becomes
/// readable during the firing, so the one that acts next is a recorded
/// choice between the two: choice 0 is fiber 3, which acted last, and
/// choice 1 is fiber 2, with its line. The world's first choice is the pick
/// at the body's wait. At one worker and at eight, with the migration
/// stress mode off and on.
// @decisions: D-2086
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_wake_by_the_system_joins_the_firings_decision() {
    let unknown = "<unknown location>";
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        assert_eq!(
            system_wake(&runtime, Vec::new()),
            (vec![3, 2], String::new(), vec![0, 0]),
            "{at}: choice 0"
        );
        assert_eq!(
            system_wake(&runtime, vec![0, 1]),
            (
                vec![2, 3],
                format!(
                    "  switch after the timers at {unknown}: fiber 2 acts (spawned at {unknown})\n"
                ),
                vec![0, 1]
            ),
            "{at}: choice 1"
        );
        runtime.shutdown();
    }
}

/// The flags of a rendered case whose timers race (`with_timer_races`,
/// D-2045).
const RACING: CaseFlags = CaseFlags {
    render: true,
    keep_output: true,
    races: true,
    faults: false,
};

/// What one run of [`timers_race`] reads: the fibers in the order they
/// acted after their sleeps, and the body after its decision
/// `test::race`, each with the case's clock then; the case's
/// clock and its pending timers right after the body's decision
/// `test::race`; the world lines and the world.
type Raced = (Vec<(u32, i128)>, i128, usize, String, Vec<i64>);

/// One run of [`case_a_race_firing_fires_the_timers_early`]: in a
/// rendered case whose timers race, replaying `world` leniently, the body
/// spawns fibers 2 and 3, which each sleep for a second, hands the turn to
/// fiber 2 at `test::go`, takes the decision `test::race` while both
/// sleep, notes itself as fiber 1, and then sleeps for five seconds
/// itself.
fn timers_race(runtime: &Runtime, world: Vec<i64>) -> Raced {
    let seen: Arc<Mutex<Option<Raced>>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, RACING);
        let case = case_of(me);
        let order: Arc<Mutex<Vec<(u32, i128)>>> = Arc::default();
        for number in [2, 3] {
            let (order, case) = (Arc::clone(&order), case.clone());
            testing::spawn(me, false, move |member| {
                assert!(sleep_for(member, 1), "the sleep raised");
                order.lock().push((number, case.clock()));
            });
        }
        assert!(
            case_hooks::decide_here(me, "test::go"),
            "choice 1 picks fiber 2"
        );
        assert!(
            !case_hooks::decide_here(me, "test::race"),
            "the body goes on"
        );
        let (clock, pending) = (case.clock(), case.timers_pending());
        order.lock().push((1, clock));
        assert!(sleep_for(me, 5), "the body's sleep raised");
        let order = order.lock().clone();
        property::end_case(me);
        *kept.lock() = Some((
            order,
            clock,
            pending,
            property::last_world_lines(me),
            property::last_world(me),
        ));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let raced = seen.lock().take();
    raced.expect("the case read nothing")
}

/// D-2045, D-2068, D-2029, review finding 19: under `with_timer_races`
/// firing the earliest timers is the last candidate of a decision while a
/// timer is armed, at a kernel's entry and at the pick of a wait. A world
/// that chooses it at the body's decision `test::race`, while fibers 2 and
/// 3 sleep and the body can still act, fires both their timers at once:
/// the clock moves to their deadline before the body's own wait, and a
/// rendered case writes one line per timer, in arming order, at the place
/// of the decision, which is then taken again. The world's choices are the
/// body's `test::go` (fiber 2), fiber 2's sleep, the pick of its wait
/// (fiber 3, with the race last), fiber 3's sleep, the pick of its wait
/// (the body), then `test::race` (the race) and that decision again. A
/// world of zeros there fires nothing early: the timers fire only when the
/// body waits. A world that chooses the race at the pick of fiber 2's wait
/// fires fiber 2's timer there, with a line at that wait, and the pick is
/// taken again, among the body, fiber 2 and fiber 3, which has not slept
/// yet, so its sleep ends a second later. The firing woke fiber 2, the
/// fiber whose turn ended, so it is the first candidate of that pick
/// (D-2044, D-1834): choice 0 lets it go on, before the body's
/// `test::race`, with no line. At one worker and at eight, with the
/// migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_race_firing_fires_the_timers_early() {
    let unknown = "<unknown location>";
    let second = 1_000_000_000_i128;
    let switches = format!(
        "  switch at {unknown} in test::go: fiber 2 acts (spawned at {unknown})\n  \
         switch at {unknown} in time::sleep: fiber 3 acts (spawned at {unknown})\n"
    );
    let timer = format!("  timer of time::sleep fired early at {unknown}\n");
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let (order, clock, pending, lines, world) = timers_race(&runtime, vec![1, 0, 1, 0, 0, 1]);
        assert_eq!(
            order,
            [(1, second), (2, second), (3, second)],
            "{at}: early"
        );
        assert_eq!((clock, pending), (second, 0), "{at}: fired before the wait");
        assert_eq!(lines, format!("{switches}{timer}{timer}"), "{at}: early");
        assert_eq!(
            world.get(..7),
            Some(&[1, 0, 1, 0, 0, 1, 0][..]),
            "{at}: {world:?}"
        );
        let (order, clock, pending, lines, world) = timers_race(&runtime, vec![1, 0, 1]);
        assert_eq!(
            order,
            [(1, 0), (2, second), (3, second)],
            "{at}: at the idle"
        );
        assert_eq!((clock, pending), (0, 2), "{at}: nothing fired early");
        assert_eq!(lines, switches, "{at}: at the idle");
        assert_eq!(
            world.get(..6),
            Some(&[1, 0, 1, 0, 0, 0][..]),
            "{at}: {world:?}"
        );
        let (order, clock, pending, lines, world) = timers_race(&runtime, vec![1, 0, 2]);
        assert_eq!(
            order,
            [(2, second), (1, second), (3, 2 * second)],
            "{at}: at the pick, fiber 2 first"
        );
        assert_eq!((clock, pending), (second, 0), "{at}: fired at the pick");
        let first =
            format!("  switch at {unknown} in test::go: fiber 2 acts (spawned at {unknown})\n");
        assert_eq!(lines, format!("{first}{timer}"), "{at}: at the pick");
        assert_eq!(
            world.get(..5),
            Some(&[1, 0, 2, 0, 0][..]),
            "{at}: {world:?}"
        );
        runtime.shutdown();
    }
}

/// The race of SR's review (D-2045, D-2037, D-1805): the decision that a
/// race firing takes again counts toward the limit again, so a race chosen
/// at the limit's last decision ends the case with the limit once the
/// decision is taken again. Fiber 2 sleeps for a second; the body then
/// takes decisions of one candidate up to the limit's last, and takes
/// `test::race` there, whose choice 1 fires the timer early: the clock
/// moves to the second, the timer's line is written, and the decision
/// taken again is the limit's first past it. The world's first three
/// choices are the body's `test::go` (fiber 2), fiber 2's sleep and the
/// pick of its wait (the body, not the race); the fourth is the race. At
/// one worker and at eight, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_decision_taken_again_after_a_race_counts_toward_the_limit() {
    let unknown = "<unknown location>";
    let lines = format!(
        "  switch at {unknown} in test::go: fiber 2 acts (spawned at {unknown})\n  \
         timer of time::sleep fired early at {unknown}\n"
    );
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let (ending, clock, written, decisions) = race_at_the_limit(&runtime);
        assert_eq!(ending, Some(case::Ending::Limit), "{at}");
        assert_eq!(clock, 1_000_000_000, "{at}: the race fired");
        assert_eq!(written, lines, "{at}");
        assert_eq!(decisions, case::MAX_DECISIONS + 1, "{at}");
        runtime.shutdown();
    }
}

/// What one run of [`race_at_the_limit`] reads: the case's ending and
/// clock right after the body's `test::race`, the world lines, and the
/// decisions counted.
type AtTheLimit = (Option<case::Ending>, i128, String, u64);

/// One run of [`case_a_decision_taken_again_after_a_race_counts_toward_the_limit`].
fn race_at_the_limit(runtime: &Runtime) -> AtTheLimit {
    let seen: Arc<Mutex<Option<AtTheLimit>>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), vec![1, 0, 0, 1], 0, RACING);
        let case = case_of(me);
        testing::spawn(me, false, |member| {
            let _ = sleep_for(member, 1);
        });
        assert!(
            case_hooks::decide_here(me, "test::go"),
            "choice 1 picks fiber 2"
        );
        let (_, counted) = case.walked();
        for _ in counted..case::MAX_DECISIONS.saturating_sub(1) {
            case.decide_now(1);
        }
        let _ = case_hooks::decide_here(me, "test::race");
        let (ending, clock, (_, decisions)) = (case.ending(), case.clock(), case.walked());
        property::end_case(me);
        *kept.lock() = Some((ending, clock, property::last_world_lines(me), decisions));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    seen.lock().take().expect("the case ran")
}

/// Where [`races_beside`] takes the body's decision with a timer armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RaceAt {
    /// At `fiber::yield_now`, with fiber 3 held.
    Yield,
    /// Inside a draw of the body, and then at `test::after` once the draw
    /// ended.
    Draw,
}

/// What one run of [`races_beside`] reads: the fibers in the order they
/// acted, each with the case's clock then, the body as fiber 1 after its
/// decision; whether that decision handed the turn over; the world lines
/// and the world.
type Beside = (Vec<(u32, i128)>, bool, String, Vec<i64>);

/// One run of [`case_a_race_is_last_at_a_yield_and_none_in_a_draw`]: in a
/// rendered case whose timers race, replaying `world` leniently, the body
/// spawns fiber 2, which sleeps for a second, and fiber 3, which notes
/// itself at once, hands the turn to fiber 2 at `test::go`, takes the
/// decision of `at` while fiber 2 sleeps and fiber 3 is held, notes
/// itself, and then sleeps for five seconds.
fn races_beside(runtime: &Runtime, at: RaceAt, world: Vec<i64>) -> Beside {
    let seen: Arc<Mutex<Option<Beside>>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, RACING);
        let case = case_of(me);
        let order: Arc<Mutex<Vec<(u32, i128)>>> = Arc::default();
        {
            let (order, case) = (Arc::clone(&order), case.clone());
            testing::spawn(me, false, move |member| {
                assert!(sleep_for(member, 1), "the sleep raised");
                order.lock().push((2, case.clock()));
            });
        }
        {
            let (order, case) = (Arc::clone(&order), case.clone());
            testing::spawn(me, false, move |_| order.lock().push((3, case.clock())));
        }
        assert!(
            case_hooks::decide_here(me, "test::go"),
            "choice 1 picks fiber 2"
        );
        let handed = match at {
            RaceAt::Yield => case_hooks::decide_yield(me),
            RaceAt::Draw => {
                assert!(property::draw_begin(me) >= 0);
                let handed = case_hooks::decide_here(me, "test::draw");
                property::draw_end(me, String::new(), String::new());
                order.lock().push((1, case.clock()));
                handed || case_hooks::decide_here(me, "test::after")
            }
        };
        order.lock().push((1, case.clock()));
        assert!(sleep_for(me, 5), "the body's sleep raised");
        let order = order.lock().clone();
        property::end_case(me);
        *kept.lock() = Some((
            order,
            handed,
            property::last_world_lines(me),
            property::last_world(me),
        ));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let raced = seen.lock().take();
    raced.expect("the case read nothing")
}

/// D-2045, D-2033, D-2054: at `fiber::yield_now` the race firing is the
/// last candidate, after the held fiber 3 and after the yielding body, so
/// choice 0 yields to fiber 3, choice 1 lets the body go on with its line,
/// and choice 2 fires fiber 2's timer early, with its line, and the yield
/// is decided again, recorded, among fibers 2 and 3 and the body, where
/// choice 0 yields to fiber 2. Inside a draw the body is the only
/// candidate, so no timer fires there and the world's choice is left for
/// the decision after the draw, which fires it. The world's first three
/// choices are the body's `test::go` (fiber 2), fiber 2's sleep and the
/// pick of its wait (the body). At one worker and at eight, with the
/// migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_race_is_last_at_a_yield_and_none_in_a_draw() {
    let unknown = "<unknown location>";
    let second = 1_000_000_000_i128;
    let go = format!("  switch at {unknown} in test::go: fiber 2 acts (spawned at {unknown})\n");
    let timer = format!("  timer of time::sleep fired early at {unknown}\n");
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let (order, handed, lines, world) = races_beside(&runtime, RaceAt::Yield, vec![1, 0, 0, 0]);
        assert_eq!(order, [(3, 0), (1, 0), (2, second)], "{at}: yield 0");
        assert!(handed, "{at}: choice 0 yields to fiber 3");
        assert_eq!(lines, go, "{at}: yield 0");
        let (order, handed, lines, world_1) =
            races_beside(&runtime, RaceAt::Yield, vec![1, 0, 0, 1]);
        assert_eq!(order, [(1, 0), (3, 0), (2, second)], "{at}: yield 1");
        assert!(!handed, "{at}: choice 1 keeps the body");
        let stays = format!("  switch at {unknown} in fiber::yield_now: fiber 1 acts\n");
        assert_eq!(lines, format!("{go}{stays}"), "{at}: yield 1");
        let (order, handed, lines, world_2) =
            races_beside(&runtime, RaceAt::Yield, vec![1, 0, 0, 2]);
        assert_eq!(
            order,
            [(2, second), (1, second), (3, second)],
            "{at}: yield 2"
        );
        assert!(handed, "{at}: the yield decided again yields to fiber 2");
        assert_eq!(lines, format!("{go}{timer}"), "{at}: yield 2");
        assert_eq!(world.get(..4), Some(&[1, 0, 0, 0][..]), "{at}: {world:?}");
        assert_eq!(
            world_1.get(..4),
            Some(&[1, 0, 0, 1][..]),
            "{at}: {world_1:?}"
        );
        assert_eq!(
            world_2.get(..5),
            Some(&[1, 0, 0, 2, 0][..]),
            "{at}: {world_2:?}"
        );
        let (order, handed, lines, world) = races_beside(&runtime, RaceAt::Draw, vec![1, 0, 0, 2]);
        assert_eq!(
            order,
            [(1, 0), (1, second), (2, second), (3, second)],
            "{at}: draw"
        );
        assert!(!handed, "{at}: the body goes on");
        assert_eq!(lines, format!("{go}{timer}"), "{at}: draw");
        assert_eq!(
            world.get(..5),
            Some(&[1, 0, 0, 2, 0][..]),
            "{at}: {world:?}"
        );
        runtime.shutdown();
    }
}

/// What fiber 3 of [`race_at_a_pick`] does once it has noted itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Third {
    /// It ends.
    Ends,
    /// It waits on a mailbox, a wait with no site, until the body sends to
    /// it.
    WaitsWithNoSite,
}

/// What one run of [`race_at_a_pick`] reads: the fibers in the order they
/// noted themselves, each with the case's clock then; the world lines and
/// the world.
type Picked = (Vec<(u32, i128)>, String, Vec<i64>);

/// One run of [`case_a_race_fires_at_a_fibers_end_and_at_a_wait_with_no_site`]:
/// in a rendered case whose timers race, replaying `world` leniently, the
/// body spawns fiber 2, which sleeps for a second, and fiber 3, which notes
/// itself and then does what `third` says, hands the turn to fiber 2 at
/// `test::go`, notes itself when the turn comes back, sends to fiber 3's
/// mailbox, and sleeps for five seconds.
fn race_at_a_pick(runtime: &Runtime, third: Third, world: Vec<i64>) -> Picked {
    let seen: Arc<Mutex<Option<Picked>>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, RACING);
        let case = case_of(me);
        let order: Arc<Mutex<Vec<(u32, i128)>>> = Arc::default();
        let mailbox = Arc::new(Mailbox::default());
        {
            let (order, case) = (Arc::clone(&order), case.clone());
            testing::spawn(me, false, move |member| {
                assert!(sleep_for(member, 1), "the sleep raised");
                order.lock().push((2, case.clock()));
            });
        }
        {
            let (order, case) = (Arc::clone(&order), case.clone());
            let mailbox = Arc::clone(&mailbox);
            testing::spawn(me, false, move |member| {
                order.lock().push((3, case.clock()));
                if third == Third::WaitsWithNoSite {
                    assert_eq!(mailbox.receive(member), 1);
                }
            });
        }
        assert!(
            case_hooks::decide_here(me, "test::go"),
            "choice 1 picks fiber 2"
        );
        order.lock().push((1, case.clock()));
        if third == Third::WaitsWithNoSite {
            mailbox.send(1, false);
        }
        assert!(sleep_for(me, 5), "the body's sleep raised");
        let order = order.lock().clone();
        property::end_case(me);
        *kept.lock() = Some((
            order,
            property::last_world_lines(me),
            property::last_world(me),
        ));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let picked = seen.lock().take();
    picked.expect("the case read nothing")
}

/// D-2094, D-2097, D-2045, D-2068: under `with_timer_races` the race firing
/// is the last candidate of the pick when the acting fiber ends, and of the
/// pick when it waits with no site. The world's first three choices are
/// the body's `test::go` (fiber 2), fiber 2's sleep and the pick of its
/// wait (fiber 3); the fourth is the pick when fiber 3 ends, or waits on
/// its mailbox, among the body and the race. Choice 0 lets the body act at
/// once, on a clock that has not moved. Choice 1 fires fiber 2's timer
/// early, with the line `timer of time::sleep fired early at the end of
/// fiber 3` or `… at <unknown location>`, and the pick is taken again,
/// recorded, among the body and fiber 2, which the firing woke: choice 0
/// gives the turn to the body, a second later. At one worker and at eight,
/// with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_race_fires_at_a_fibers_end_and_at_a_wait_with_no_site() {
    let unknown = "<unknown location>";
    let second = 1_000_000_000_i128;
    let switches = format!(
        "  switch at {unknown} in test::go: fiber 2 acts (spawned at {unknown})\n  \
         switch at {unknown} in time::sleep: fiber 3 acts (spawned at {unknown})\n"
    );
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        for (third, place) in [
            (Third::Ends, "the end of fiber 3"),
            (Third::WaitsWithNoSite, unknown),
        ] {
            let at = format!("{threads} workers, stress {stress}, {third:?}");
            let (order, lines, world) = race_at_a_pick(&runtime, third, vec![1, 0, 1, 0]);
            assert_eq!(order, [(3, 0), (1, 0), (2, second)], "{at}: choice 0");
            assert_eq!(lines, switches, "{at}: choice 0");
            assert_eq!(world.get(..4), Some(&[1, 0, 1, 0][..]), "{at}: {world:?}");
            let (order, lines, world) = race_at_a_pick(&runtime, third, vec![1, 0, 1, 1]);
            assert_eq!(order, [(3, 0), (1, second), (2, second)], "{at}: the race");
            let timer = format!("  timer of time::sleep fired early at {place}\n");
            assert_eq!(lines, format!("{switches}{timer}"), "{at}: the race");
            assert_eq!(
                world.get(..5),
                Some(&[1, 0, 1, 1, 0][..]),
                "{at}: {world:?}"
            );
        }
        runtime.shutdown();
    }
}

/// What one run of [`race_at_an_unnamed_end`] reads: the world lines and
/// the world.
type LinesAndWorld = (String, Vec<i64>);

/// One run of [`case_a_race_at_a_fibers_end_gives_its_spawn_place`]: in a
/// rendered case whose timers race, replaying `world` leniently, the body
/// spawns `sleepers` fibers, from fiber 2 on, which sleep for a second,
/// then two fibers that end at once, and sleeps for five seconds. Gives the
/// world lines and the world.
fn race_at_an_unnamed_end(runtime: &Runtime, sleepers: usize, world: Vec<i64>) -> LinesAndWorld {
    let seen: Arc<Mutex<Option<LinesAndWorld>>> = Arc::default();
    let kept = Arc::clone(&seen);
    in_a_case(runtime, move |me| {
        property::end_case(me);
        property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, RACING);
        for _ in 0..sleepers {
            testing::spawn(me, false, move |member| {
                assert!(sleep_for(member, 1), "the sleep raised");
            });
        }
        testing::spawn(me, false, move |_| {});
        testing::spawn(me, false, move |_| {});
        assert!(sleep_for(me, 5), "the body's sleep raised");
        property::end_case(me);
        *kept.lock() = Some((property::last_world_lines(me), property::last_world(me)));
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        0
    });
    let picked = seen.lock().take();
    picked.expect("the case read nothing")
}

/// D-2101, D-2094, D-2068, D-2029: a race firing chosen at the pick when a
/// fiber ends gives that fiber's spawn place after its number when no
/// earlier line named it, on the first of its lines only. Every choice is
/// 0, so no line names a fiber, up to the pick when the first of the two
/// fibers that end at once ends, whose candidates are the other one and
/// the race; the race fires the sleepers' timers early, one line each. At
/// one worker and at eight, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_a_race_at_a_fibers_end_gives_its_spawn_place() {
    let unknown = "<unknown location>";
    let one = format!(
        "  timer of time::sleep fired early at the end of fiber 3 (spawned at {unknown})\n"
    );
    let two = format!(
        "  timer of time::sleep fired early at the end of fiber 4 (spawned at {unknown})\n  \
         timer of time::sleep fired early at the end of fiber 4\n"
    );
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let (lines, world) = race_at_an_unnamed_end(&runtime, 1, vec![0, 0, 0, 0, 1]);
        assert_eq!(lines, one, "{at}: {world:?}");
        assert_eq!(
            world.get(..5),
            Some(&[0, 0, 0, 0, 1][..]),
            "{at}: {world:?}"
        );
        let (lines, world) = race_at_an_unnamed_end(&runtime, 2, vec![0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(lines, two, "{at}: {world:?}");
        assert_eq!(
            world.get(..7),
            Some(&[0, 0, 0, 0, 0, 0, 1][..]),
            "{at}: {world:?}"
        );
        runtime.shutdown();
    }
}

/// D-2096, D-2079, D-2045: the decision after an idle firing offers no race
/// candidate, also under `with_timer_races`. Fibers 2 and 3 sleep for a
/// second and the body for five; the firing at the idle wakes fibers 2 and
/// 3, and the decision among them is the world's sixth choice, after the
/// body's sleep and wait, fiber 2's sleep and wait and fiber 3's sleep,
/// each of which has the race as its last candidate. A choice of 2 there,
/// which would be the race, is read as the bound, 1: fiber 2 acts first,
/// with its line, and the body's timer does not fire early. At one worker
/// and at eight, with the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_no_race_at_the_decision_after_an_idle_firing() {
    let unknown = "<unknown location>";
    let line =
        format!("  switch after the timers at {unknown}: fiber 2 acts (spawned at {unknown})\n");
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let at = format!("{threads} workers, stress {stress}");
        let (order, _, lines, world) =
            timers_wake_with(&runtime, &[1, 1], vec![0, 0, 0, 0, 0, 2], RACING);
        assert_eq!(order, [2, 3], "{at}");
        assert_eq!(lines, line, "{at}");
        assert_eq!(
            world.get(..6),
            Some(&[0, 0, 0, 0, 0, 1][..]),
            "{at}: {world:?}"
        );
        runtime.shutdown();
    }
}

/// D-2198, D-2085, D-2029, D-2204: the scope that `property::run_parallel`
/// names names its opener's decisions only. The body opens it and names it
/// at its call, so the body's decision there, a join in it, reads
/// `property::run_parallel` at the call, and so does the spawn place of the
/// member; the member's own decision keeps its own operation and place. A
/// member that opens and names a scope of its own, a `run_parallel` inside
/// `perform`, names its own decisions there and the spawn place of its
/// fiber, whose decision keeps its own. At one worker and at eight, with
/// the migration stress mode off and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_run_parallel_names_the_decisions_of_its_opener_only() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
        let kept = Arc::clone(&seen);
        in_a_case(&runtime, move |me| {
            property::end_case(me);
            property::begin_case(me, Mode::Strict, Vec::new(), vec![1; 5], 0, RENDERED);
            let scope = open_scope(me);
            property::name_run_parallel(me, "a.cheby:4:3".to_owned());
            let fiber = spawn_into(me, scope, move |member| {
                let _: bool = case_hooks::decide_here(member, "test::member");
                let inner = open_scope(member);
                property::name_run_parallel(member, "b.cheby:7:2".to_owned());
                let grand = spawn_into(member, inner, |grand| {
                    let _: bool = case_hooks::decide_here(grand, "test::grand");
                    values::nil()
                });
                let _: bool = case_hooks::decide_here(member, "test::inner");
                release(grand);
                assert!(close_scope(member, inner));
                values::nil()
            });
            // The body's join, a decision with the member beside it.
            let _: bool = case_hooks::decide_here(me, "fiber::join");
            release(fiber);
            assert!(close_scope(me, scope));
            property::end_case(me);
            *kept.lock() = (property::last_world_lines(me), property::last_world(me));
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            0
        });
        let (lines, world) = seen.lock().clone();
        assert_eq!(
            lines,
            "  switch at a.cheby:4:3 in property::run_parallel: fiber 2 acts \
             (spawned at a.cheby:4:3)\n  \
             switch at <unknown location> in test::member: fiber 1 acts\n  \
             switch at b.cheby:7:2 in property::run_parallel: fiber 3 acts \
             (spawned at b.cheby:7:2)\n  \
             switch at <unknown location> in test::grand: fiber 2 acts\n  \
             switch at b.cheby:7:2 in property::run_parallel: fiber 3 acts\n",
            "{threads} workers, stress {stress}"
        );
        assert_eq!(world, [1; 5], "{threads} workers, stress {stress}");
        runtime.shutdown();
    }
}

/// D-2198, D-2029: the second spawn of the opener of the scope that
/// `property::run_parallel` named, with the first list's fiber ready
/// beside it, and the scope's close, with the second one ready, are
/// decisions named by `property::run_parallel` at the call, and so is the
/// spawn place of both fibers. At one worker and at eight, with the migration stress mode off
/// and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_run_parallel_names_its_opener_s_spawns_and_close() {
    for (threads, stress) in worker_counts() {
        let runtime = testing::tuned(threads, stress, true);
        let seen: Arc<Mutex<(String, Vec<i64>)>> = Arc::default();
        let kept = Arc::clone(&seen);
        in_a_case(&runtime, move |me| {
            property::end_case(me);
            property::begin_case(me, Mode::Strict, Vec::new(), vec![1; 2], 0, RENDERED);
            // The case's own scope, whose close decides nothing, then the
            // one that `run_parallel` opens inside it.
            let own = open_scope(me);
            let scope = open_scope(me);
            property::name_run_parallel(me, "a.cheby:4:3".to_owned());
            let first = spawn_into(me, scope, |_| values::nil());
            let second = spawn_into(me, scope, |_| values::nil());
            release(first);
            release(second);
            assert!(close_scope(me, scope));
            assert!(close_scope(me, own));
            property::end_case(me);
            *kept.lock() = (property::last_world_lines(me), property::last_world(me));
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            0
        });
        let (lines, world) = seen.lock().clone();
        assert_eq!(
            lines,
            "  switch at a.cheby:4:3 in property::run_parallel: fiber 2 acts \
             (spawned at a.cheby:4:3)\n  \
             switch at a.cheby:4:3 in property::run_parallel: fiber 3 acts \
             (spawned at a.cheby:4:3)\n",
            "{threads} workers, stress {stress}"
        );
        assert_eq!(world, [1; 2], "{threads} workers, stress {stress}");
        runtime.shutdown();
    }
}

/// D-2198, D-1838, D-858: the fiber that opened the scope that
/// `property::run_parallel` named, waiting at that scope's end, is named in
/// the case's deadlock by `property::run_parallel` at the call, while the
/// member spawned into the scope keeps its own line, in a case that renders
/// and in one that does not, whose text a report that is not deterministic
/// may show. At one worker and at eight, with the migration stress mode off
/// and on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_run_parallel_names_its_opener_in_a_deadlock() {
    for ((threads, stress), render) in
        worker_counts().flat_map(|counts| [(counts, true), (counts, false)])
    {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let ended = ended_case_with(&runtime, &domain, render, |me| {
            let user = open_scope(me);
            property::name_run_parallel(me, "a.cheby:4:3".to_owned());
            release(spawn_into(me, user, |member| {
                assert!(!sleep_for(member, i64::MAX), "the endless sleep returned");
                0
            }));
            assert!(!close_scope(me, user), "the scope's end was cut off");
        });
        assert_eq!(
            ended,
            (
                property::status::ENDED,
                format!(
                    "all fibers are blocked\n  blocked in property::run_parallel at a.cheby:4:3\n{}",
                    blocked("time::sleep")
                )
            ),
            "{threads} workers, stress {stress}, render {render}"
        );
        runtime.shutdown();
        assert_eq!(
            domain.live_objects(),
            0,
            "{threads} workers, stress {stress}, render {render}"
        );
    }
}
