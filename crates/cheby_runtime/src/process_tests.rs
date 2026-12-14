//! Tests of the `std::process` kernel (D-1022, D-1023, D-709), and of
//! `process::exit` inside a case of a property (D-2056), with the helper
//! that the case tests of `std::io`, `std::file` and `std::process` share
//! ([`one_case`]).

use std::sync::Arc;

use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::{EntryConfig, EntryMode, EntryOutcome, run_entry, run_task};
use crate::fiber_ops::detached_tests::{
    close_scope, config, detach, new_channel, open_scope, receive_on, release, runtime,
};
use crate::property::{self, CaseFlags, Mode, status};
use crate::sched::{DetachedGroup, Runtime, testing};

use super::process::{cheby_process_sys_exit, exit_status, take_test_exit, test_exit_report};

/// What one case of a property left (D-2049): the bits `end_case`
/// returned, the world it recorded and the text of its ending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaseEnd {
    pub(crate) status: i64,
    pub(crate) world: Vec<i64>,
    pub(crate) ending: String,
}

/// The flags of a case that keeps its output and renders nothing.
pub(crate) const KEPT: CaseFlags = CaseFlags {
    render: false,
    keep_output: true,
    races: false,
    faults: false,
};

/// Runs `body` on `me` in one case of a new property, opened as std's
/// runner opens it (`property::start`, `begin_case` with the lenient world
/// `world`, then a scope whose body calls `sys_case_enter` first), and
/// ends the property after it: what the case left. A body that raised is
/// caught at the case's scope, as `run_body`'s scope catches it.
pub(crate) fn one_case(
    me: &ExecCtx,
    world: Vec<i64>,
    flags: CaseFlags,
    body: impl FnOnce(&ExecCtx),
) -> CaseEnd {
    assert!(property::start(me) > 0, "the property did not start");
    property::begin_case(me, Mode::Lenient, Vec::new(), world, 0, flags);
    let scope = open_scope(me);
    property::enter_case(me);
    body(me);
    let _ = close_scope(me, scope);
    let status = property::end_case(me);
    let end = CaseEnd {
        status,
        world: property::last_world(me),
        ending: property::last_ending(me),
    };
    property::end(me);
    end
}

/// Runs `body` as a root of `group` on `runtime`, charging `domain`,
/// and returns what it returned.
pub(crate) fn root_in(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    group: &Arc<DetachedGroup>,
    body: impl FnOnce(&ExecCtx) -> u64 + Send + 'static,
) -> u64 {
    let outcome = testing::start_root_in(runtime, &config(domain), group, body)
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
    match outcome {
        EntryOutcome::Returned(word) => word,
        other @ (EntryOutcome::Panicked(_)
        | EntryOutcome::Exited(_)
        | EntryOutcome::Deadlocked(_)) => panic!("the root did not return: {other:?}"),
    }
}

/// The running fiber's context pointer, as kernels take it.
fn ctx_of(me: &ExecCtx) -> *mut ExecCtx {
    std::ptr::from_ref(me).cast_mut()
}

/// D-1022: a status from 0 to 255 is used as given; any other, negative or
/// larger, is 255, so a failure never wraps to success.
#[test]
fn process_exit_status_is_clamped_to_255() {
    for status in [0, 1, 2, 42, 101, 255] {
        assert_eq!(i64::from(exit_status(status)), status);
    }
    for status in [-1, -255, 256, 257, 1 << 32, i64::MIN, i64::MAX] {
        assert_eq!(exit_status(status), 255, "{status}");
    }
}

/// D-1023: the failure text of a test that called `exit`.
#[test]
fn process_exit_test_report_names_the_status() {
    assert_eq!(test_exit_report(4), "process::exit called with status 4\n");
}

/// A thunk that calls `exit(300)`.
unsafe extern "C" fn exit_300(ctx: *mut ExecCtx) -> u64 {
    // SAFETY: the entry's own context.
    unsafe { cheby_process_sys_exit(ctx, 300) }
}

/// A thunk that calls `exit(4)`.
unsafe extern "C" fn exit_4(ctx: *mut ExecCtx) -> u64 {
    // SAFETY: the entry's own context.
    unsafe { cheby_process_sys_exit(ctx, 4) }
}

/// D-1022, D-709: on an isolated `main` entry (the thread backend) `exit`
/// is a termination: the host receives `Exited` with the clamped status,
/// and no test exit is recorded.
#[test]
fn process_exit_on_an_isolated_run_entry_terminates() {
    let config = EntryConfig {
        domain: Domain::new(),
        ..EntryConfig::new(EntryMode::Run)
    };
    // SAFETY: a test thunk with the entry ABI.
    let outcome = unsafe { run_entry(exit_300, &config) };
    assert_eq!(outcome.unwrap(), EntryOutcome::Exited(255));
}

/// D-1023, D-714: on an isolated test entry (the thread backend) `exit`
/// records its status for the test host, once, and ends the entry.
#[test]
fn process_exit_on_an_isolated_test_entry_records_the_status() {
    let config = EntryConfig {
        domain: Domain::new(),
        ..EntryConfig::new(EntryMode::Test)
    };
    // SAFETY: a test thunk with the entry ABI.
    let outcome = unsafe { run_entry(exit_4, &config) };
    assert_eq!(outcome.unwrap(), EntryOutcome::Exited(4));
    assert_eq!(take_test_exit(), Some(4));
    assert_eq!(take_test_exit(), None);
}

/// D-1022, D-709: on a root of a runtime under `cheby run`, `exit` fixes
/// the status, halts the runtime and sends `Exited` to the host; the
/// calling fiber stops where it is.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn process_exit_on_a_runtime_root_halts_with_its_status() {
    for threads in [1, 4] {
        let runtime = runtime(threads);
        let shared = runtime.shared_handle();
        let domain = Domain::new();
        let run = EntryConfig {
            mode: EntryMode::Run,
            ..config(&domain)
        };
        let outcome = testing::start_root_with(&runtime, &run, |me| {
            // SAFETY: the root's own context.
            unsafe { cheby_process_sys_exit(ctx_of(me), 9) }
        })
        .recv_timeout(testing::hang())
        .unwrap();
        assert_eq!(outcome, EntryOutcome::Exited(9));
        assert_eq!(shared.exit_status(), Some(9));
        assert!(shared.terminated());
        runtime.halt();
    }
}

/// `exit` on `me` inside a case: it raises, so the body unwinds.
fn exit_in_case(me: &ExecCtx, status: i64) {
    // SAFETY: the running fiber's context.
    let _ = unsafe { cheby_process_sys_exit(ctx_of(me), status) };
}

/// D-2056, D-2049: `process::exit` inside a case ends the case, not the
/// program: the case reports `ENDED` with the status a host would get
/// (`exit(300)` reads 255), the runtime is not terminated, and the root
/// goes on and returns. The same from a detached fiber of the case, whose
/// exit cancels the body's wait. At one and at four workers.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn process_exit_in_a_case_ends_the_case_not_the_program() {
    for threads in [1, 4] {
        let runtime = testing::runtime(threads);
        let shared = runtime.shared_handle();
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let (sender, receiver) = std::sync::mpsc::channel();
        let returned = root_in(&runtime, &domain, &group, move |me| {
            let direct = one_case(me, Vec::new(), KEPT, |me| exit_in_case(me, 300));
            let detached = one_case(me, Vec::new(), KEPT, |me| {
                let (tx, rx) = new_channel(me, 0);
                detach(me, |member| {
                    exit_in_case(member, 3);
                    crate::values::nil()
                });
                // Nobody sends: the exit's cancellation ends the wait.
                assert!(receive_on(me, rx).is_none(), "the wait was not cancelled");
                release(tx);
                release(rx);
            });
            sender.send((direct, detached)).unwrap();
            5
        });
        assert_eq!(returned, 5, "at {threads} workers");
        let (direct, detached) = receiver.recv().unwrap();
        for (end, expected) in [(direct, 255), (detached, 3)] {
            assert_eq!(end.status & status::ENDED, status::ENDED, "{end:?}");
            assert_eq!(
                end.ending,
                format!("process::exit called with status {expected}"),
                "at {threads} workers"
            );
        }
        assert!(!shared.terminated(), "the exit ended the program");
        assert_eq!(shared.exit_status(), None);
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "objects leaked");
    }
}

/// D-2056, D-2036: on the thread backend (an isolated test entry), an exit
/// inside a case unwinds the entry's thread instead of parking it: the
/// case ends with the exit, no test exit is recorded, and the entry goes
/// on and returns.
#[test]
fn process_exit_in_a_case_on_the_thread_backend_unwinds() {
    let domain = Domain::new();
    let config = EntryConfig {
        domain: Arc::clone(&domain),
        ..EntryConfig::new(EntryMode::Test)
    };
    let seen = Arc::new(parking_lot::Mutex::new(None));
    let into = Arc::clone(&seen);
    // SAFETY: the task releases every word it makes.
    let outcome = unsafe {
        run_task(&config, move || {
            let me = crate::entry::current_fiber().unwrap();
            let end = one_case(me, Vec::new(), KEPT, |me| exit_in_case(me, 7));
            *into.lock() = Some(end);
            1
        })
    };
    assert_eq!(outcome.unwrap(), EntryOutcome::Returned(1));
    assert_eq!(take_test_exit(), None, "the exit was a test's exit");
    let end = seen.lock().clone().unwrap();
    assert_eq!(end.status & status::ENDED, status::ENDED, "{end:?}");
    assert_eq!(end.ending, "process::exit called with status 7");
    assert_eq!(domain.live_objects(), 0, "objects leaked");
}
