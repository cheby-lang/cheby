//! Tests of the property runtime (D-1986): the case object's reads in the
//! three modes (D-1963), the sink's budget and spans (D-1805), the draw
//! flag (D-1966), the hash seed of a case (D-1815), the numbering and the
//! running flag (D-1964), the session record (D-1830), the restore at a
//! scope's close and at a fiber's end, and the kept backtrace (D-1979).
//! The pure tests run on an isolated entry, which works on every platform;
//! the others are Rust-level fibers on a `Runtime`, as
//! `fiber_ops::detached_tests`, whose harness they use.
//!
//! The interim panics of D-1969 are tested here for the spawn kernels and
//! the select, beside their own tests for the sleep (`time_tests`), the
//! timed scope (`fiber_ops::timeout_tests`) and the sockets
//! (`net_tests`), which use [`in_a_case`] and [`raised_message`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{
    CASE_SCOPE_OPENER, Mode, Recorded, Session, SessionEntry, SessionInit, SessionResults,
    TAIL_CALLED, Uncontrolled, Verdict, begin, case_backtrace, case_open, cut_at_case_scope,
    draw_begin, draw_end, drawing, end, end_case, fail_report, hash_seed, holds_run,
    keep_backtrace, label, last_backtrace, last_draws, last_labels, last_record, last_spans,
    last_values, note, read, session_entries, session_of, session_record, session_verdict,
    set_stream, skip, start, status, stream, uncontrolled, verdict_code, world,
};
use crate::abi::{PanicKind, Word};
use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::{EntryConfig, EntryMode, EntryOutcome, current_seed, run_task};
use crate::fiber_ops::cancel::cheby_fiber_sys_cancel;
use crate::fiber_ops::detached::cheby_fiber_sys_spawn_detached;
use crate::fiber_ops::detached_tests::{
    close_scope, config, detach, new_channel, open_scope, release, runtime, send_on, spawn_into,
    until_cancelled, yield_until,
};
use crate::fiber_ops::scope::cheby_fiber_take_failure;
use crate::fiber_ops::select::{
    cheby_selector_sys_add_after, cheby_selector_sys_add_receive, cheby_selector_sys_new,
    cheby_selector_sys_select_now, cheby_selector_sys_wait,
};
use crate::fiber_ops::spawn::{cheby_fiber_sys_spawn, cheby_fiber_sys_spawn_with_stack};
use crate::fiber_ops::testing::cancel_running_fiber_at_next_entry;
use crate::generic::tests::closure;
use crate::panic::{PanicReport, UNKNOWN_LOCATION};
use crate::sched::{DetachedGroup, Runtime, testing};
use crate::unwind::record::{UnwindRecord, start_panic, take_unwound};
use crate::{capture, values};

const THREADS: [usize; 3] = [1, 2, 4];

/// The kernel the tests name when they read the last case's lines.
const LINES: &str = "property::sys_session_verdict";

/// Runs `body` on an isolated entry of `config` and requires that it
/// returned.
fn on_entry_with(config: &EntryConfig, body: impl FnOnce(&ExecCtx) + Send + 'static) {
    // SAFETY: the task handles no Cheby word.
    let outcome = unsafe {
        run_task(config, move || {
            body(crate::entry::current_fiber().unwrap());
            1
        })
    };
    assert_eq!(outcome.unwrap(), EntryOutcome::Returned(1));
}

/// Runs `body` on an isolated entry with no session.
fn on_entry(body: impl FnOnce(&ExecCtx) + Send + 'static) {
    on_entry_with(&EntryConfig::new(EntryMode::Test), body);
}

/// Runs `body` as a root in `group` and returns its outcome.
fn root_in(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    group: &Arc<DetachedGroup>,
    body: impl FnOnce(&ExecCtx) -> u64 + Send + 'static,
) -> EntryOutcome {
    testing::start_root_in(runtime, &config(domain), group, body)
        .recv_timeout(testing::hang())
        .expect("the root fiber hung")
}

/// Starts a panic on the fiber as a raise does, with `backtrace`, and
/// sets the flag: the fiber is unwinding, as after a kernel's raise.
fn panic_with(me: &ExecCtx, message: &str, backtrace: Option<&str>) {
    let report = PanicReport::new(PanicKind::Explicit, Some(message), "a.cheby:1:1")
        .with_backtrace(backtrace.map(Box::from));
    start_panic(me, report);
    crate::unwind::guard::set_flag(me);
}

/// A case with nothing to replay.
fn generated(me: &ExecCtx) {
    begin(me, Mode::Generate, Vec::new(), 0, false, true);
}

/// D-1963: a lenient read clamps a value above its bound and is an
/// overrun past the prefix; the record holds what was consumed, and
/// choices left unread are dropped.
#[test]
fn lenient_reads_clamp_and_overrun_past_the_end() {
    on_entry(|me| {
        assert!(start(me) > 0);
        begin(me, Mode::Lenient, vec![3, 9, 4, 8], 0, false, true);
        assert_eq!(read(me, 5), 3);
        assert!(note(me, 3));
        assert_eq!(read(me, 5), 5, "9 is read as the bound");
        assert!(note(me, 5));
        assert_eq!(end_case(me), 0, "unread choices are dropped");
        assert_eq!(last_record(me), [3, 5]);
        begin(me, Mode::Lenient, vec![1], 0, false, true);
        assert_eq!(read(me, 2), 1);
        assert!(note(me, 1));
        assert_eq!(read(me, 2), -1, "past the end");
        assert_eq!(end_case(me), status::OVERRUN);
        end(me);
    });
}

/// D-1963: a strict read above its bound and one past the prefix are
/// overruns, and choices left unread are bit 8; a record read whole
/// within its bounds gives no bit.
#[test]
fn strict_reads_overrun_above_the_bound_and_report_unread_choices() {
    on_entry(|me| {
        assert!(start(me) > 0);
        begin(me, Mode::Strict, vec![2, 7], 0, false, true);
        assert_eq!(read(me, 4), 2);
        assert!(note(me, 2));
        assert_eq!(read(me, 4), -1, "7 is above the bound");
        assert_eq!(end_case(me), status::OVERRUN | status::UNREAD);
        begin(me, Mode::Strict, vec![2, 7, 1], 0, false, true);
        assert_eq!(read(me, 9), 2);
        assert!(note(me, 2));
        assert_eq!(end_case(me), status::UNREAD);
        begin(me, Mode::Strict, vec![2], 0, false, true);
        assert_eq!(read(me, 2), 2);
        assert!(note(me, 2));
        assert_eq!(read(me, 2), -1, "past the end");
        assert_eq!(end_case(me), status::OVERRUN);
        begin(me, Mode::Strict, vec![0, 5], 0, false, true);
        for bound in [0, 5] {
            let value = read(me, bound);
            assert!(note(me, value));
        }
        assert_eq!(end_case(me), 0);
        assert_eq!(last_record(me), [0, 5]);
        end(me);
    });
}

/// D-1963, D-1986: a generated case reads nothing from a prefix; its
/// choices come from the sink alone, and the world sequence stays empty
/// in wave 1 (D-1804).
#[test]
fn generated_cases_record_what_the_sink_appends() {
    on_entry(|me| {
        assert!(start(me) > 0);
        begin(me, Mode::Generate, Vec::new(), 41, false, true);
        assert_eq!(stream(me), 41);
        set_stream(me, 42);
        assert_eq!(stream(me), 42);
        for choice in [7, 0, 3] {
            assert!(note(me, choice));
        }
        assert_eq!(world(me), Vec::<i64>::new());
        assert_eq!(end_case(me), 0);
        assert_eq!(last_record(me), [7, 0, 3]);
        end(me);
    });
}

/// D-1805: the sink takes 10,000 choices and refuses the next, which
/// marks the case too large, and so skipped; spans nest and close with
/// the record's length.
#[test]
fn the_sink_keeps_the_budget_and_the_spans() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        assert!(note(me, -1));
        assert!(note(me, 5));
        assert!(note(me, -1));
        assert!(note(me, 6));
        assert!(note(me, -2));
        assert!(note(me, -2));
        assert!(note(me, -2), "a close with nothing open changes nothing");
        assert_eq!(end_case(me), 0);
        assert_eq!(last_spans(me), [(1, 2), (0, 2)]);
        generated(me);
        for choice in 0..10_000 {
            assert!(note(me, choice), "choice {choice}");
        }
        assert!(!note(me, 1), "the 10,001st choice");
        assert!(!note(me, 2), "and every later one");
        assert_eq!(end_case(me), status::SKIPPED | status::TOO_LARGE);
        assert_eq!(last_record(me).len(), 10_000);
        end(me);
    });
}

/// D-1966: the draw flag answers -1 outside a case, the render and
/// replay bits inside one, and -2 while a draw runs, until it ends.
#[test]
fn draw_begin_answers_outside_inside_and_while_drawing() {
    on_entry(|me| {
        assert_eq!(draw_begin(me), -1, "no property");
        assert!(start(me) > 0);
        assert_eq!(draw_begin(me), -1, "no case");
        begin(me, Mode::Generate, Vec::new(), 0, true, true);
        assert_eq!(draw_begin(me), 1, "a generated case that renders");
        assert!(drawing(me));
        assert_eq!(draw_begin(me), -2, "inside a generator");
        draw_end(me, "  draw at a.cheby:2:3: 7".to_owned(), "7".to_owned());
        assert!(!drawing(me));
        assert_eq!(draw_begin(me), 1);
        draw_end(me, String::new(), String::new());
        end_case(me);
        assert_eq!(last_draws(me), "  draw at a.cheby:2:3: 7\n");
        assert_eq!(last_values(me, LINES), ["7"]);
        begin(me, Mode::Strict, vec![1], 0, false, true);
        assert_eq!(draw_begin(me), 2, "a replay that does not render");
        draw_end(me, String::new(), String::new());
        end_case(me);
        assert_eq!(last_draws(me), "");
        end(me);
        assert_eq!(draw_begin(me), -1, "the property ended");
    });
}

/// D-1812, D-1817: the skip mark is bit 1 of the case's end, and the
/// labels of the last case are read sorted, once each; the next case
/// starts with none.
#[test]
fn skips_and_labels_are_kept_for_the_last_case() {
    on_entry(|me| {
        assert!(start(me) > 0);
        assert!(!case_open(me));
        generated(me);
        assert!(case_open(me));
        label(me, "small".to_owned());
        label(me, "empty".to_owned());
        label(me, "small".to_owned());
        skip(me);
        assert_eq!(end_case(me), status::SKIPPED);
        assert!(!case_open(me));
        assert_eq!(last_labels(me), ["empty", "small"]);
        generated(me);
        assert!(last_labels(me).is_empty(), "begin clears the last case");
        assert_eq!(end_case(me), 0);
        end(me);
        assert!(!holds_run(me));
    });
}

/// D-1815: inside a case the fiber's hash seed is the case's, and a map
/// made in the case takes it; the outer one is back after the case's end,
/// also when the case set it twice, and a map made then takes the outer
/// one.
#[test]
fn a_case_runs_under_its_own_hash_seed() {
    on_entry(|me| {
        crate::hamt::kernels(&mut Vec::new());
        let outer = current_seed();
        assert!(start(me) > 0);
        generated(me);
        hash_seed(me, 77);
        assert_eq!(current_seed(), 77);
        let inside = one_entry_map();
        // SAFETY: a live map.
        assert_eq!(unsafe { crate::hamt::seed_of(inside) }, Some(77));
        hash_seed(me, 78);
        assert_eq!(current_seed(), 78);
        end_case(me);
        assert_eq!(current_seed(), outer);
        let after = one_entry_map();
        // SAFETY: live maps.
        unsafe {
            assert_eq!(crate::hamt::seed_of(after), Some(outer));
            assert_eq!(
                crate::hamt::seed_of(inside),
                Some(77),
                "a map keeps its seed"
            );
        }
        release(inside);
        release(after);
        end(me);
    });
}

/// A new map of one entry, `1: 2`, owned: it takes the fiber's hash seed.
fn one_entry_map() -> Word {
    let (key, value) = (
        crate::abi::tag_int(1).unwrap(),
        crate::abi::tag_int(2).unwrap(),
    );
    // SAFETY: the empty map and tagged integers, borrowed.
    unsafe { crate::hamt::cheby_map_insert(crate::hamt::cheby_map_new(), key, value) }
}

/// D-1964: an isolated entry, which has no group, counts on its control
/// block, with its session when the host gives one (D-1830); a start on a
/// fiber that holds a run is refused and not counted.
#[test]
fn an_isolated_entry_counts_on_its_control_block() {
    let session = Arc::new(Session::new(SessionInit {
        seed: 5,
        cases: 30,
        name: "app \"sorts\"".to_owned(),
        entries: Vec::new(),
    }));
    let kept = Arc::clone(&session);
    let config = EntryConfig {
        session: Some(kept),
        ..EntryConfig::new(EntryMode::Test)
    };
    on_entry_with(&config, |me| {
        let session = session_of(me).unwrap();
        assert_eq!(
            (session.seed(), session.cases(), session.name()),
            (5, 30, "app \"sorts\"")
        );
        assert_eq!(start(me), 1);
        assert!(holds_run(me));
        assert_eq!(start(me), 0, "the fiber holds a run");
        end(me);
        assert_eq!(start(me), 2);
        end(me);
        assert!(!holds_run(me));
    });
    assert_eq!(session.take().started, 2);
    on_entry(|me| {
        assert!(session_of(me).is_none());
        assert_eq!(start(me), 1, "a fresh entry counts from 1");
        end(me);
    });
}

/// D-1964, D-1813: properties count from 1 per group; a start on another
/// fiber of the group while one runs returns 0 and is not counted, and
/// the REPL's restart counts from 1 again (D-1996).
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn properties_count_per_group_and_refuse_a_second_one() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert_eq!(start(me), 1);
            let scope = open_scope(me);
            let refused = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&refused);
            let fiber = spawn_into(me, scope, move |child| {
                seen.store(start(child) == 0, Ordering::SeqCst);
                values::nil()
            });
            assert!(close_scope(me, scope));
            release(fiber);
            assert!(refused.load(Ordering::SeqCst), "another fiber's start");
            end(me);
            assert_eq!(start(me), 2, "the refused start was not counted");
            end(me);
            me.conc.group().unwrap().restart_property_numbers();
            assert_eq!(start(me), 1);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1));
        let other = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &other, |me| {
            let first = start(me);
            end(me);
            u64::try_from(first).unwrap()
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "another group");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
    }
}

/// D-1830, D-1813: without a session a property has no entries, and its
/// verdicts and recorded cases go nowhere: a failing property under
/// `cheby run` records its case into nothing.
#[test]
fn without_a_session_the_session_kernels_do_nothing() {
    on_entry(|me| {
        assert!(start(me) > 0);
        assert_eq!(session_entries(me, 1), Vec::new());
        generated(me);
        end_case(me);
        session_verdict(me, 0, verdict_code::FAILED);
        session_record(me, 1, "AAA".to_owned(), -1);
        assert!(session_of(me).is_none());
        end(me);
    });
}

/// D-1830: a test's session gives the kernels its seed, cases, name and
/// entries, and takes back verdicts, recorded entries and the properties
/// started, which the host takes after the teardown.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_sessions_results_are_taken_after_the_teardown() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let session = Arc::new(Session::new(SessionInit {
        seed: 9,
        cases: 100,
        name: "app \"ok\"".to_owned(),
        entries: vec![
            SessionEntry {
                index: 0,
                property: 1,
                token: "AAA".to_owned(),
            },
            SessionEntry {
                index: 2,
                property: 2,
                token: "BBB".to_owned(),
            },
            SessionEntry {
                index: 3,
                property: 1,
                token: "CCC".to_owned(),
            },
        ],
    }));
    let group = DetachedGroup::for_test(None, Some(Arc::clone(&session)));
    assert!(Arc::ptr_eq(group.session().unwrap(), &session));
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let session = session_of(me).unwrap();
        assert_eq!(start(me), 1);
        assert_eq!(
            session.entries(1),
            [(0, "AAA".to_owned()), (3, "CCC".to_owned())]
        );
        assert_eq!(session.entries(4), Vec::new());
        assert_eq!(
            session_entries(me, 1),
            [(0, "AAA".to_owned()), (3, "CCC".to_owned())]
        );
        begin(me, Mode::Strict, vec![1], 0, true, true);
        assert!(note(me, read(me, 3)));
        assert_eq!(draw_begin(me), 3);
        draw_end(me, "  draw at a.cheby:1:1: 1".to_owned(), "1".to_owned());
        assert_eq!(end_case(me), 0);
        session_verdict(me, 0, verdict_code::PASSED);
        session_verdict(me, 3, verdict_code::UNFOLLOWABLE);
        session_verdict(me, 2, verdict_code::FAILED);
        session_verdict(me, 2, verdict_code::NOT_DETERMINISTIC);
        session_record(me, 1, "DDD".to_owned(), 3);
        session_record(me, 2, "EEE".to_owned(), -1);
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.teardown(&group);
    assert_eq!(
        session.take(),
        SessionResults {
            started: 1,
            verdicts: vec![
                (0, Verdict::Passed, vec!["1".to_owned()]),
                (3, Verdict::Unfollowable, Vec::new()),
                (2, Verdict::Failed, vec!["1".to_owned()]),
                (2, Verdict::Failed, Vec::new()),
            ],
            recorded: vec![
                Recorded {
                    property: 1,
                    token: "DDD".to_owned(),
                    draws: vec!["1".to_owned()],
                    replaces: Some(3),
                },
                Recorded {
                    property: 2,
                    token: "EEE".to_owned(),
                    draws: vec!["1".to_owned()],
                    replaces: None,
                },
            ],
        }
    );
    assert_eq!(session.take(), SessionResults::default(), "taken once");
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1986: a scope opened before a
/// property and closed by a cancellation that passed through an open case
/// ends the case and the run: the hash seed is back, the case's capture
/// is gone, the group's running flag is clear, and the next property
/// starts as number 2.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_cancellation_through_a_case_clears_the_run_at_the_close() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let test_capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&test_capture)), None);
        let outcome = root_in(&runtime, &domain, &group, |me| {
            let outer = current_seed();
            let scope = open_scope(me);
            assert_eq!(start(me), 1);
            begin(me, Mode::Generate, Vec::new(), 0, false, false);
            hash_seed(me, 99);
            assert!(capture::route(capture::Stream::Stdout, &[b"dropped"]).is_some());
            cancel_running_fiber_at_next_entry(me);
            assert!(testing::entry_check(me), "the cancellation is delivered");
            assert!(!close_scope(me, scope));
            assert!(!holds_run(me));
            assert!(!me.conc.group().unwrap().property_home().running());
            assert_eq!(current_seed(), outer);
            assert!(capture::route(capture::Stream::Stdout, &[b"kept"]).is_some());
            assert_eq!(start(me), 2);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1));
        let chunks = test_capture.take();
        assert_eq!(
            chunks,
            [capture::Chunk::Write(
                capture::Stream::Stdout,
                b"kept".to_vec()
            )]
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
    }
}

/// D-1966, D-1986: a scope opened inside a case
/// whose body panicked inside a generator clears the draw flag at its
/// close, and the run and its case go on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_close_after_a_panic_while_drawing_clears_the_draw_flag() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        assert_eq!(start(me), 1);
        generated(me);
        let scope = open_scope(me);
        assert_eq!(draw_begin(me), 0);
        panic_with(me, "in a generator", None);
        assert!(!close_scope(me, scope));
        assert!(!drawing(me));
        assert!(holds_run(me));
        assert!(case_open(me));
        assert_eq!(draw_begin(me), 0, "the next draw starts");
        draw_end(me, String::new(), String::new());
        // A scope opened while a draw runs leaves the flag set.
        assert_eq!(draw_begin(me), 0);
        let inner = open_scope(me);
        assert!(close_scope(me, inner));
        assert!(drawing(me));
        draw_end(me, String::new(), String::new());
        end_case(me);
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1985, D-1986: a
/// fiber spawned outside any case that is cancelled by its owner while its
/// case is open ends its run at its base frame, so the group's flag is
/// clear and the parent's next property is number 2.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_fiber_cancelled_inside_a_case_ends_its_run() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            let scope = open_scope(me);
            let inside = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&inside);
            let fiber = spawn_into(me, scope, move |child| {
                assert_eq!(start(child), 1);
                generated(child);
                hash_seed(child, 5);
                seen.store(true, Ordering::SeqCst);
                until_cancelled(child)
            });
            yield_until(me, || inside.load(Ordering::SeqCst));
            // SAFETY: the running fiber's context and a live scope.
            unsafe { cheby_fiber_sys_cancel(std::ptr::from_ref(me).cast_mut(), scope) };
            close_scope(me, scope);
            release(fiber);
            assert!(!me.conc.group().unwrap().property_home().running());
            assert_eq!(start(me), 2);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1));
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
    }
}

/// D-1985, D-1986: a root that unwinds past a property ends its
/// run at its base frame, so its group's next property starts, as
/// number 2.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_root_that_unwinds_past_a_property_clears_the_flag() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        assert_eq!(start(me), 1);
        generated(me);
        panic_with(me, "out of the root", None);
        0
    });
    assert!(matches!(outcome, EntryOutcome::Panicked(_)), "{outcome:?}");
    assert!(!group.property_home().running());
    assert_eq!(group.property_home().started_count(), 1);
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let second = start(me);
        end(me);
        u64::try_from(second).unwrap()
    });
    assert_eq!(outcome, EntryOutcome::Returned(2));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1979: with a backtrace on the report (`CHEBY_BACKTRACE=1`), a panic
/// in a case keeps its backtrace, which the case's end keeps for the run
/// and the next begin clears; the fail path puts the last case's
/// backtrace on the property's report, kind `Property`, and leaves no run
/// on the fiber when the report is raised.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_failing_property_reports_the_backtrace_of_its_last_case() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        assert_eq!(start(me), 1);
        generated(me);
        let scope = open_scope(me);
        panic_with(me, "first", Some("backtrace:\n  first\n"));
        assert!(!close_scope(me, scope));
        let scope = open_scope(me);
        panic_with(me, "second", Some("backtrace:\n  second\n"));
        assert!(!close_scope(me, scope));
        assert_eq!(
            case_backtrace(me).as_deref(),
            Some("backtrace:\n  second\n")
        );
        end_case(me);
        assert_eq!(
            last_backtrace(me).as_deref(),
            Some("backtrace:\n  second\n")
        );
        generated(me);
        assert_eq!(last_backtrace(me), None, "begin clears the last case");
        assert_eq!(case_backtrace(me), None);
        let scope = open_scope(me);
        panic_with(me, "third", Some("backtrace:\n  third\n"));
        assert!(!close_scope(me, scope));
        end_case(me);
        let report = fail_report(me, "property failed after 3 cases", "a.cheby:4:5", true);
        assert!(!holds_run(me));
        assert!(!group_running(me));
        assert_eq!(report.kind, PanicKind::Property);
        assert_eq!(report.location, "a.cheby:4:5");
        assert_eq!(
            report.to_string(),
            "panicked at a.cheby:4:5:\nproperty failed after 3 cases\nbacktrace:\n  third\n"
        );
        // SAFETY: the running fiber's context, from this outermost frame.
        unsafe {
            crate::unwind::raise::raise_prepared_from_runtime(
                std::ptr::from_ref(me).cast_mut(),
                report,
            );
        };
        match take_unwound(me) {
            Some(UnwindRecord::Panic(raised)) => {
                assert_eq!(raised.backtrace(), Some("backtrace:\n  third\n"));
                assert_eq!(raised.kind, PanicKind::Property);
            }
            other => panic!("no panic: {other:?}"),
        }
        // Without `attach`, and with a case still open, nothing is kept.
        assert_eq!(start(me), 2);
        generated(me);
        let scope = open_scope(me);
        panic_with(me, "fourth", Some("backtrace:\n  fourth\n"));
        assert!(!close_scope(me, scope));
        let report = fail_report(me, "gave up", "a.cheby:1:1", false);
        assert_eq!(report.backtrace(), None);
        assert!(!holds_run(me));
        // With `attach` and a case still open, the case ends first, so its
        // kept backtrace is the report's, and its hash seed is back.
        let outer = current_seed();
        assert_eq!(start(me), 3);
        generated(me);
        hash_seed(me, 31);
        let scope = open_scope(me);
        panic_with(me, "fifth", Some("backtrace:\n  fifth\n"));
        assert!(!close_scope(me, scope));
        let report = fail_report(me, "property failed after 1 case", "a.cheby:2:2", true);
        assert_eq!(report.backtrace(), Some("backtrace:\n  fifth\n"));
        assert_eq!(current_seed(), outer);
        assert!(!holds_run(me));
        assert!(!group_running(me));
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1986, D-1815, D-1962: `sys_property_end` with a case still open ends
/// the case as a scope's close would: the hash seed is back, the case's
/// output is dropped, and the run and the group's flag are gone.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_end_of_a_property_ends_its_open_case() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let test_capture = capture::Capture::new();
    let group = DetachedGroup::for_test(Some(Arc::clone(&test_capture)), None);
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let outer = current_seed();
        assert_eq!(start(me), 1);
        begin(me, Mode::Generate, Vec::new(), 0, false, false);
        hash_seed(me, 99);
        assert!(capture::route(capture::Stream::Stdout, &[b"dropped"]).is_some());
        end(me);
        assert!(!holds_run(me));
        assert!(!group_running(me));
        assert_eq!(current_seed(), outer);
        assert!(capture::route(capture::Stream::Stdout, &[b"kept"]).is_some());
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    assert_eq!(
        test_capture.take(),
        [capture::Chunk::Write(
            capture::Stream::Stdout,
            b"kept".to_vec()
        )]
    );
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1986: a scope opened between a property's start and a case's begin
/// (which std's runner never does) and closed by a cancellation that
/// passed through the case ends that case at the close: the hash seed is
/// back and the case's output dropped, while the run stays. A scope of
/// the same kind whose body returned leaves the case open.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_close_after_an_unwinding_through_a_case_ends_the_case() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let test_capture = capture::Capture::new();
    let group = DetachedGroup::for_test(Some(Arc::clone(&test_capture)), None);
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let outer = current_seed();
        assert_eq!(start(me), 1);
        let scope = open_scope(me);
        begin(me, Mode::Generate, Vec::new(), 0, false, false);
        assert!(note(me, 4));
        assert!(close_scope(me, scope), "the body returned");
        assert!(case_open(me), "a returned body leaves the case open");
        end_case(me);
        let scope = open_scope(me);
        begin(me, Mode::Generate, Vec::new(), 0, false, false);
        hash_seed(me, 99);
        assert!(note(me, 3));
        assert!(capture::route(capture::Stream::Stdout, &[b"dropped"]).is_some());
        cancel_running_fiber_at_next_entry(me);
        assert!(testing::entry_check(me), "the cancellation is delivered");
        assert!(!close_scope(me, scope));
        assert!(!case_open(me));
        assert!(holds_run(me), "the run stays");
        assert_eq!(current_seed(), outer);
        assert_eq!(last_record(me), [3]);
        assert!(capture::route(capture::Stream::Stdout, &[b"kept"]).is_some());
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    assert_eq!(
        test_capture.take(),
        [capture::Chunk::Write(
            capture::Stream::Stdout,
            b"kept".to_vec()
        )]
    );
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-1985, D-1986, D-710: a detached fiber, spawned outside any case,
/// that holds an open case when its group's teardown cancels it ends its
/// run at its base frame, so the group's flag is clear and its next
/// property is number 2.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_fiber_torn_down_inside_a_case_ends_its_run() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let inside = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&inside);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            let started = Arc::clone(&seen);
            detach(me, move |child| {
                assert_eq!(start(child), 1);
                generated(child);
                hash_seed(child, 5);
                started.store(true, Ordering::SeqCst);
                until_cancelled(child)
            });
            yield_until(me, || seen.load(Ordering::SeqCst));
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1));
        assert!(inside.load(Ordering::SeqCst));
        assert!(group.property_home().running(), "the detached fiber's run");
        runtime.teardown(&group);
        let home = group.property_home();
        assert!(!home.running(), "at {threads} workers");
        assert_eq!(home.try_start(), Some(2));
        home.finish();
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
    }
}

/// D-1996: a root started in the REPL's mode counts its properties from 1
/// in the session's group, while roots of other modes go on counting.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn each_repl_entry_counts_its_properties_from_one() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let repl = EntryConfig {
        mode: EntryMode::Repl,
        ..config(&domain)
    };
    let two = || {
        |me: &ExecCtx| {
            let first = start(me);
            end(me);
            let second = start(me);
            end(me);
            u64::try_from(first * 10 + second).unwrap()
        }
    };
    for entry in 0..2 {
        let outcome = testing::start_root_in(&runtime, &repl, &group, two())
            .recv_timeout(testing::hang())
            .expect("the root fiber hung");
        assert_eq!(outcome, EntryOutcome::Returned(12), "entry {entry}");
    }
    let outcome = root_in(&runtime, &domain, &group, two());
    assert_eq!(outcome, EntryOutcome::Returned(34), "a test root goes on");
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

// ---------------------------------------------------------------------
// The interim panics (D-1969)
// ---------------------------------------------------------------------

/// The fiber's context pointer, as kernels take it.
fn ctx_of(me: &ExecCtx) -> *mut ExecCtx {
    std::ptr::from_ref(me).cast_mut()
}

/// Runs `body` inside an open, generated case of a new property on the
/// running fiber, then ends the case and the property, and gives back what
/// `body` computed.
pub(crate) fn in_a_case<T>(me: &ExecCtx, body: impl FnOnce() -> T) -> T {
    assert!(start(me) > 0, "the property did not start");
    generated(me);
    let result = body();
    end_case(me);
    end(me);
    result
}

/// The message of the panic that the last kernel raised on the fiber,
/// which must be an `Explicit` panic of unknown location (D-732), with
/// the flag cleared; `None` when nothing was raised.
pub(crate) fn raised_message(me: &ExecCtx) -> Option<String> {
    match take_unwound(me) {
        None => None,
        Some(UnwindRecord::Panic(report)) => {
            assert_eq!(report.kind, PanicKind::Explicit);
            assert_eq!(report.location, UNKNOWN_LOCATION);
            Some(report.message)
        }
        Some(other) => panic!("not a panic: {other:?}"),
    }
}

/// D-1969: the three messages, word for word.
#[test]
fn the_interim_panics_name_what_the_case_did() {
    assert_eq!(
        Uncontrolled::Fiber.message(),
        "a case spawned a fiber, and controlled cases are not built yet"
    );
    assert_eq!(
        Uncontrolled::Timer.message(),
        "a case armed a timer, and controlled cases are not built yet"
    );
    assert_eq!(
        Uncontrolled::Socket.message(),
        "a case opened a socket, and controlled cases are not built yet"
    );
}

/// D-1969: the check raises only in an open case: not on a fiber that
/// holds no run, and not between the cases of a run.
#[test]
fn only_an_open_case_panics() {
    on_entry(|me| {
        uncontrolled(me, Uncontrolled::Fiber);
        assert_eq!(raised_message(me), None, "no run");
        assert!(start(me) > 0);
        uncontrolled(me, Uncontrolled::Timer);
        assert_eq!(raised_message(me), None, "between cases");
        generated(me);
        // The guard catches the raise as a kernel's does.
        crate::unwind::guard::guarded(Some(ctx_of(me)), || {
            uncontrolled(me, Uncontrolled::Socket);
        });
        assert_eq!(
            raised_message(me).as_deref(),
            Some(Uncontrolled::Socket.message())
        );
        assert!(case_open(me), "the panic leaves the case to the runner");
        end_case(me);
        end(me);
    });
}

/// D-1997: an interim panic marks the open case before it is raised, so
/// `sys_case_end` reports it even when a scope of the body caught the
/// panic. The first mark stays; a skip is reported beside it; the next
/// case begins unmarked. The mark drops the backtrace kept before it, and
/// the first one kept after it, the marked panic's, stays.
#[test]
fn an_interim_panic_marks_its_case() {
    on_entry(|me| {
        let raise = |what| {
            crate::unwind::guard::guarded(Some(ctx_of(me)), || uncontrolled(me, what));
            raised_message(me)
        };
        assert!(start(me) > 0);
        generated(me);
        keep_backtrace(me, Box::from("backtrace:\n  earlier\n"));
        assert_eq!(
            raise(Uncontrolled::Fiber).as_deref(),
            Some(Uncontrolled::Fiber.message())
        );
        // With `CHEBY_BACKTRACE=1` the raise kept its own backtrace;
        // without it, nothing: either way not the earlier one.
        let marked = case_backtrace(me);
        assert_ne!(marked.as_deref(), Some("backtrace:\n  earlier\n"));
        keep_backtrace(me, Box::from("backtrace:\n  marked\n"));
        assert_eq!(
            raise(Uncontrolled::Timer).as_deref(),
            Some(Uncontrolled::Timer.message()),
            "a marked case still panics"
        );
        keep_backtrace(me, Box::from("backtrace:\n  later\n"));
        let kept = marked.unwrap_or_else(|| String::from("backtrace:\n  marked\n"));
        assert_eq!(case_backtrace(me), Some(kept));
        assert_eq!(end_case(me), status::SPAWNED, "the first mark stays");
        generated(me);
        skip(me);
        assert_eq!(
            raise(Uncontrolled::Socket).as_deref(),
            Some(Uncontrolled::Socket.message())
        );
        assert_eq!(end_case(me), status::SKIPPED | status::OPENED);
        generated(me);
        assert_eq!(
            raise(Uncontrolled::Timer).as_deref(),
            Some(Uncontrolled::Timer.message())
        );
        assert_eq!(end_case(me), status::ARMED);
        generated(me);
        assert_eq!(end_case(me), 0, "a mark does not outlive its case");
        end(me);
    });
}

/// D-1969: `fiber::spawn`, `fiber::spawn_with_stack` and
/// `fiber::spawn_detached` in a case panic before they reserve anything:
/// the scope gets no member and no handle is made. Between cases and
/// outside a property they spawn as before.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_case_that_spawns_a_fiber_panics() {
    for threads in [1, 4] {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            let members = me.conc.group().unwrap().live();
            let scope = open_scope(me);
            // Never called: each spawn below panics first.
            let function = closure(&[values::int_word(0)]);
            let raised = in_a_case(me, || {
                // The case's body scope, as the runner's `fiber::scope`.
                let body = open_scope(me);
                // SAFETY: the running fiber's context, a live scope and a
                // live closure, borrowed.
                unsafe { cheby_fiber_sys_spawn(ctx_of(me), body, function) };
                let spawned = raised_message(me);
                // SAFETY: as above.
                unsafe { cheby_fiber_sys_spawn_with_stack(ctx_of(me), body, 1 << 20, function) };
                let with_stack = raised_message(me);
                // SAFETY: the running fiber's context and a live closure.
                unsafe { cheby_fiber_sys_spawn_detached(ctx_of(me), function) };
                let detached = raised_message(me);
                assert!(!close_scope(me, body), "the body scope keeps the panic");
                // SAFETY: the running fiber's context, right after a failed
                // close.
                release(unsafe { cheby_fiber_take_failure(ctx_of(me)) });
                [spawned, with_stack, detached]
            });
            release(function);
            let fiber = Some(Uncontrolled::Fiber.message().to_owned());
            assert_eq!(raised, [fiber.clone(), fiber.clone(), fiber]);
            assert_eq!(
                me.conc.group().unwrap().live(),
                members,
                "no detached fiber joined the group"
            );
            // Between the cases of a run, and with no run, a spawn works.
            assert!(start(me) > 0);
            let between = spawn_into(me, scope, |_| values::nil());
            end(me);
            let outside = spawn_into(me, scope, |_| values::nil());
            let ran = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&ran);
            detach(me, move |_| {
                seen.store(true, Ordering::SeqCst);
                values::nil()
            });
            yield_until(me, || ran.load(Ordering::SeqCst));
            assert!(close_scope(me, scope));
            release(between);
            release(outside);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// A selector of one timer arm of `seconds` and `nanoseconds` and, when
/// `rx` is given, a receive arm on it; owned. The apply closures are the
/// stand-ins `1` (the timer) and `2` (the receive arm).
fn selector_of(me: &ExecCtx, seconds: i64, nanoseconds: i64, rx: Option<Word>) -> Word {
    // SAFETY: the running fiber's context and live values, borrowed.
    unsafe {
        let empty = cheby_selector_sys_new(ctx_of(me));
        let timed = cheby_selector_sys_add_after(
            ctx_of(me),
            empty,
            seconds,
            nanoseconds,
            values::int_word(1),
        );
        release(empty);
        let Some(rx) = rx else {
            return timed;
        };
        let both = cheby_selector_sys_add_receive(ctx_of(me), timed, rx, values::int_word(2));
        release(timed);
        both
    }
}

/// D-1969: a `select` in a case with a timer arm that is pending (one
/// second) or never ends panics, even when its receive arm is ready, and
/// takes nothing; `select_now` with a pending timer arm and a `select`
/// whose only timer arm has elapsed do not panic. Outside the case the
/// same selects work as before.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_select_with_a_pending_timer_arm_panics_in_a_case() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let (tx, rx) = new_channel(me, 1);
        assert_eq!(
            send_on(me, tx, values::int_word(5)),
            Some(Ok(values::nil()))
        );
        let pending = selector_of(me, 1, 0, Some(rx));
        let endless = selector_of(me, i64::MAX, 999_999_999, None);
        let elapsed = selector_of(me, 0, 0, None);
        let alone = selector_of(me, 1, 0, None);
        let (raised, now, zero) = in_a_case(me, || {
            // SAFETY: the running fiber's context and live selectors,
            // borrowed.
            unsafe {
                cheby_selector_sys_wait(ctx_of(me), pending);
                let pending = raised_message(me);
                cheby_selector_sys_wait(ctx_of(me), endless);
                let raised = [pending, raised_message(me)];
                let now = cheby_selector_sys_select_now(ctx_of(me), alone);
                assert_eq!(raised_message(me), None, "select_now");
                let zero = cheby_selector_sys_wait(ctx_of(me), elapsed);
                assert_eq!(raised_message(me), None, "an elapsed arm");
                (raised, now, zero)
            }
        });
        let timer = Some(Uncontrolled::Timer.message().to_owned());
        assert_eq!(raised, [timer.clone(), timer]);
        assert_eq!(now, values::none(), "a pending timer arm is not ready");
        assert_eq!(zero, values::int_word(1));
        // Outside the case the ready receive arm is taken, and the value
        // the panicking select left is still there.
        // SAFETY: as above.
        let chosen = unsafe { cheby_selector_sys_wait(ctx_of(me), pending) };
        assert_eq!(chosen, values::int_word(2));
        let taken = me.conc.select.holds_value();
        assert!(taken, "the select took the buffered value");
        // SAFETY: the running fiber's context; the receiver only fixes
        // the type, and `Nil` stands for it.
        let value = unsafe {
            crate::fiber_ops::select::cheby_selector_take_selected(ctx_of(me), values::nil())
        };
        release(value);
        for word in [pending, endless, elapsed, alone, tx, rx] {
            release(word);
        }
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// Whether the running fiber's group has a property running.
fn group_running(me: &ExecCtx) -> bool {
    me.conc.group().unwrap().property_home().running()
}

/// D-1986: the property kind has code 11 and its default message, and its
/// report prints as every report does.
#[test]
fn the_property_kind_prints_as_a_report() {
    assert_eq!(PanicKind::from_code(11), Some(PanicKind::Property));
    assert_eq!(PanicKind::Property.code(), 11);
    assert_eq!(PanicKind::Property.default_message(), "property failed");
    let report = PanicReport::new(PanicKind::Property, None, "src/main.cheby:3:5");
    assert_eq!(
        report.to_string(),
        "panicked at src/main.cheby:3:5:\nproperty failed\n"
    );
    assert_eq!(Mode::from_code(0), Some(Mode::Generate));
    assert_eq!(Mode::from_code(1), Some(Mode::Lenient));
    assert_eq!(Mode::from_code(2), Some(Mode::Strict));
    assert_eq!(Mode::from_code(3), None);
}

/// D-1999, D-2009: the kept backtrace is cut at the case's scope. The frame
/// of `std::property::run_body` and everything outward of it go, the walk's
/// last lines included, and so do the frames of `std::property`,
/// `std::random` and `std::fiber` inward of it up to the first frame of
/// other code, each with its fold line. A text without the opener's frame
/// is kept as it is.
#[test]
fn the_kept_backtrace_is_cut_at_the_case_scope() {
    let runner = "  in std::property::for_all_at::{fn#0}\n  in std::random::with_generator\n  \
                  in std::fiber::scope_run\n  in std::fiber::scope\n  in std::property::run_body\n";
    let outer = "  in std::property::confirm\n  in std::property::for_all_at\n  \
                 in demo::main at a.cheby:9:3\n";
    let cut =
        |frames: &str, end: &str| cut_at_case_scope(&format!("backtrace:\n{frames}{runner}{end}"));
    // A panic in the body: its frames only.
    let body = "  in demo::small at a.cheby:2:10\n";
    assert_eq!(
        cut(body, "").as_deref(),
        Some("backtrace:\n  in demo::small at a.cheby:2:10\n")
    );
    assert_eq!(cut(body, outer), cut(body, ""), "the outer frames go");
    for end in [
        "  <called from outside Cheby code>\n",
        "  (12 more frames)\n  (more frames not walked)\n",
    ] {
        assert_eq!(cut(body, &format!("{outer}{end}")), cut(body, ""), "{end}");
    }
    // A panic while `for_all` draws, in a function given to a generator:
    // that function's frames and `std::gen`'s stay, `draw_at` goes.
    let drawn = "  in demo::halve at a.cheby:7:10\n  in std::gen::map::{fn#1}\n  in std::gen::nested\n  \
                 in std::gen::in_span::{fn#0}\n  in std::gen::draw_with\n  in std::property::draw_at\n";
    assert_eq!(
        cut(drawn, outer).as_deref(),
        Some(
            "backtrace:\n  in demo::halve at a.cheby:7:10\n  in std::gen::map::{fn#1}\n  \
             in std::gen::nested\n  in std::gen::in_span::{fn#0}\n  in std::gen::draw_with\n"
        )
    );
    // Frames of the three modules that the body called stay: the cut stops
    // at the first frame of other code. A body that calls
    // `random::with_generator`, and one that raises a caught panic again
    // with `fiber::raise` (D-1097), as the UI tests
    // `property_with_generator_in_body` and `property_raise_in_body` run.
    for called in [
        "  in demo::small::{fn#0} at a.cheby:4:14\n  in std::random::with_generator\n  \
         in demo::small at a.cheby:3:5\n",
        "  in std::fiber::raise\n  in demo::main::{fn#0} at a.cheby:6:5\n",
    ] {
        assert_eq!(
            cut(called, outer).as_deref(),
            Some(&*format!("backtrace:\n{called}")),
            "{called}"
        );
    }
    // A fold line goes with its frame, and stays with a frame of the body.
    let folded = "  in demo::down at a.cheby:3:5\n  in demo::down at a.cheby:3:5\n  \
                  in demo::down at a.cheby:3:5\n  (repeated 4 more times)\n";
    assert_eq!(
        cut(folded, outer).as_deref(),
        Some(&*format!("backtrace:\n{folded}"))
    );
    let repeated_runner = "  in demo::small at a.cheby:2:10\n  in std::random::with_generator\n  \
                           in std::random::with_generator\n  in std::random::with_generator\n  \
                           (repeated 2 more times)\n";
    assert_eq!(cut(repeated_runner, outer), cut(body, ""));
    // A test of `std::property` is named `std::property "<name>"`: its body
    // is not the runner's.
    let std_test = "  in std::property \"a test\"::{fn#0}\n";
    assert_eq!(
        cut(std_test, outer).as_deref(),
        Some("backtrace:\n  in std::property \"a test\"::{fn#0}\n")
    );
    // Only frames of the runner, as for a body that raises a caught panic
    // again with `fiber::raise` in tail position: the innermost stays, so
    // the report keeps a frame, and a fold line under it goes.
    assert_eq!(
        cut("  in std::fiber::raise\n", outer).as_deref(),
        Some("backtrace:\n  in std::fiber::raise\n")
    );
    assert_eq!(
        cut(
            "  in std::fiber::raise\n  in std::fiber::raise\n  (repeated 3 more times)\n",
            outer
        )
        .as_deref(),
        Some("backtrace:\n  in std::fiber::raise\n")
    );
    // A function of `std::random` that the body called in tail position
    // is no frame of `std::property`: it stays.
    assert_eq!(
        cut("  in std::random::int_between\n", outer).as_deref(),
        Some("backtrace:\n  in std::random::int_between\n")
    );
    // The innermost opener is the case's: a property inside a body keeps
    // nothing of the outer case.
    assert_eq!(
        cut(&format!("{body}{runner}{outer}"), "").as_deref(),
        Some("backtrace:\n  in demo::small at a.cheby:2:10\n")
    );
    // No opener: the no-frames line of an interim panic (D-2007), and a
    // walk capped inside the body, are kept as they are, the walk's count
    // of the frames it did not print included.
    assert_eq!(
        cut_at_case_scope("backtrace:\n  <no frames: the panic was raised in runtime code>\n"),
        None
    );
    assert_eq!(
        cut_at_case_scope("backtrace:\n  in demo::down at a.cheby:3:5\n  (62 more frames)\n"),
        None
    );
    assert_eq!(cut_at_case_scope("backtrace:\n  earlier\n"), None);
}

/// D-2020, refines D-2009: when the cut leaves no frame, the heading is
/// followed by the line that says tail calls replaced the body's frames.
#[test]
fn a_cut_without_frames_says_why() {
    let outer = "  in std::property::confirm\n  in std::property::for_all_at\n  \
                 in demo::main at a.cheby:9:3\n";
    let bare = format!("backtrace:\n{TAIL_CALLED}\n");
    assert_eq!(
        bare,
        "backtrace:\n  <no frames: tail calls replaced the body's frames>\n"
    );
    // A body whose last call panics in a kernel: the tail call replaced
    // the body's frame, so the runner's closure that called the body is
    // innermost. No frame of `std::property` is shown (D-1999), under
    // `for_all` and under `check`.
    for closure in ["for_all_at", "check_at"] {
        assert_eq!(
            cut_at_case_scope(&format!(
                "backtrace:\n  in std::property::{closure}::{{fn#0}}\n  \
                 in std::random::with_generator\n  in std::fiber::scope_run\n  \
                 in std::fiber::scope\n  in std::property::run_body\n{outer}"
            ))
            .as_deref(),
            Some(&*bare),
            "{closure}"
        );
    }
    // A folded run of `std::property` frames goes with its fold line.
    assert_eq!(
        cut_at_case_scope(&format!(
            "backtrace:\n  in std::property::x\n  in std::property::x\n  \
             in std::property::x\n  (repeated 2 more times)\n  \
             in std::property::run_body\n{outer}"
        ))
        .as_deref(),
        Some(&*bare)
    );
    // A report already cut has no opener: an outer case that keeps it, as
    // the report of a property inside a body, cuts it no further.
    assert_eq!(cut_at_case_scope(&bare), None);
    // The opener is the innermost frame: nothing was inward of it, and the
    // cut leaves no frame either.
    assert_eq!(
        cut_at_case_scope(&format!(
            "backtrace:\n  in std::property::run_body\n{outer}"
        ))
        .as_deref(),
        Some(&*bare)
    );
}

/// D-1999, D-2009: a case keeps its panic's backtrace cut, and a text
/// without the opener's frame unchanged.
#[test]
fn a_case_keeps_its_backtrace_cut() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        keep_backtrace(
            me,
            Box::from(
                "backtrace:\n  in demo::small at a.cheby:2:10\n  in std::fiber::scope\n  \
                 in std::property::run_body\n  in std::property::confirm\n",
            ),
        );
        assert_eq!(
            case_backtrace(me).as_deref(),
            Some("backtrace:\n  in demo::small at a.cheby:2:10\n")
        );
        keep_backtrace(me, Box::from("backtrace:\n  later\n"));
        assert_eq!(case_backtrace(me).as_deref(), Some("backtrace:\n  later\n"));
        end_case(me);
        end(me);
    });
}

/// D-1999, D-2009: the opener is the std function that opens the case's
/// scope, so a rename in `std/property.cheby` fails here before it changes
/// what a report prints.
#[test]
fn the_case_scope_opener_opens_the_case_scope() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let source = std::fs::read_to_string(root.join("property.cheby")).unwrap();
    let name = CASE_SCOPE_OPENER.strip_prefix("std::property::").unwrap();
    let start = source
        .find(&format!("\nfn {name}("))
        .expect("the opener is a function of std::property");
    let body = source.get(start..).unwrap();
    let body = body.get(..body.find("\n}\n").unwrap()).unwrap();
    assert!(body.contains("sys_case_hash_seed("), "{body}");
    assert!(
        body.contains("fiber::scope(fn(_) { random::with_generator("),
        "{body}"
    );
}
