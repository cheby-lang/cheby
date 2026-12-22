//! Tests of the property runtime (D-1986): the case object's reads in the
//! three modes (D-1963), the sink's budget and spans (D-1805), the draw
//! flag (D-1966), the hash seed of a case (D-1815), the numbering and the
//! running flag (D-1964), the session record (D-1830), the restore at a
//! scope's close and at a fiber's end, and the kept backtrace (D-1979).
//! The pure tests run on an isolated entry, which works on every platform;
//! the others are Rust-level fibers on a `Runtime`, as
//! `fiber_ops::detached_tests`, whose harness they use.
//!
//! The uncontrolled endings of D-1969, D-2036 and D-2215 are tested here
//! for their texts and their marks, and for the select and the sockets on
//! the thread backend, beside their own tests for the thread backend's
//! spawns (`fiber_ops::case_tests`), sleep (`time_tests`), timed scope
//! (`fiber_ops::timeout_tests`) and sockets (`net_tests`), which use
//! [`in_a_case`] and [`raised_message`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;

use super::{
    CASE_SCOPE_OPENER, Mode, PERFORM_TAIL_CALLED, Recorded, RecordedTarget, STEP_NOTE, Session,
    SessionEntry, SessionInit, SessionResults, TAIL_CALLED, Uncontrolled, Verdict, begin,
    case_backtrace, case_open, cut_at_case_scope, cut_list_frames, cut_outer_runner_frames,
    detached_backtrace, draw_begin, draw_end, drawing, end, end_case, fail_report, hash_seed,
    holds_run, keep_backtrace, label, last_backtrace, last_draws, last_labels, last_record,
    last_spans, last_values, last_world, note, read, session_entries, session_of, session_record,
    session_verdict, set_stream, skip, start, status, stream, uncontrolled, verdict_code,
};
use super::{CaseFlags, begin_case, case_id, case_ref, case_seen, derives_stream, enter_case};
use super::{end_case_as, last_ending};
use crate::abi::{PanicKind, Word};
use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::{EntryConfig, EntryMode, EntryOutcome, current_seed, run_task};
use crate::fiber_ops::cancel::cheby_fiber_sys_cancel;
use crate::fiber_ops::detached_tests::{
    close_scope, config, detach, new_channel, open_scope, release, runtime, send_on, spawn_into,
    until_cancelled, yield_until,
};
use crate::fiber_ops::scope::cheby_fiber_take_failure;
use crate::fiber_ops::select::{
    cheby_selector_sys_add_after, cheby_selector_sys_add_receive, cheby_selector_sys_new,
    cheby_selector_sys_select_now, cheby_selector_sys_wait,
};
use crate::fiber_ops::testing::cancel_running_fiber_at_next_entry;
use crate::panic::{PanicReport, UNKNOWN_LOCATION};
use crate::sched::case::Ending;
use crate::sched::case::{CaseMode, CaseRef, FinishSeen, Phase, Seen, World};
use crate::sched::{DetachedGroup, Runtime, testing};
use crate::unwind::record::{UnwindRecord, start_panic, take_unwound};
use crate::{capture, context, values};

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

/// [`keep_backtrace`] of a panic that no list's panic matches (D-2199).
fn keep(me: &ExecCtx, backtrace: &str) {
    keep_backtrace(me, Box::from(backtrace), "a panic", "a.cheby:1:1");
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
/// choices come from the sink alone, and its world is empty (D-1804,
/// D-2038).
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
        let world = World {
            stream: 41,
            ..World::default()
        };
        assert_eq!(case_seen(me).unwrap().world, world);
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
        session_record(me, 1, "AAA".to_owned(), -1, 0);
        assert!(session_of(me).is_none());
        end(me);
    });
}

/// D-1830: a test's session gives the kernels its seed, cases, name and
/// entries, and takes back verdicts, recorded entries and the properties
/// started, which the host takes after the teardown. A recorded entry
/// names the target its token's byte names: none, `native` or `js`
/// (D-2047, D-2062).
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
        session_record(me, 1, "DDD".to_owned(), 3, 0);
        session_record(me, 2, "EEE".to_owned(), -1, 1);
        session_record(me, 2, "FFF".to_owned(), -1, 2);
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
                    target: None,
                },
                Recorded {
                    property: 2,
                    token: "EEE".to_owned(),
                    draws: vec!["1".to_owned()],
                    replaces: None,
                    target: Some(RecordedTarget::Native),
                },
                Recorded {
                    property: 2,
                    token: "FFF".to_owned(),
                    draws: vec!["1".to_owned()],
                    replaces: None,
                    target: Some(RecordedTarget::Js),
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
// The uncontrolled endings (D-1969, D-2036, D-2215)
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

/// D-1969, D-2071, D-2215: the three messages, word for word: the thread
/// backend's three keep wave 1's form, the socket's included, now that it
/// holds only there.
#[test]
fn the_uncontrolled_panics_name_what_the_case_did() {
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
    assert_eq!(
        Ending::Uncontrolled(Uncontrolled::Socket).text(),
        "panicked at <unknown location>:\na case opened a socket, and controlled cases are not built yet"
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

/// D-1997, D-2049, D-2053: an uncontrolled panic ends the open case before it is
/// raised, so `sys_case_end` reports the ending even when a scope of the
/// body caught the panic. The first ending stays; a skip is reported beside
/// it; the next case begins with none. The ending drops the backtrace kept
/// before it, and the first one kept after it, the ending's panic's, stays.
// @decisions: D-1997
#[test]
fn an_uncontrolled_panic_ends_its_case() {
    on_entry(|me| {
        let raise = |what| {
            crate::unwind::guard::guarded(Some(ctx_of(me)), || uncontrolled(me, what));
            raised_message(me)
        };
        let shown = |what: Uncontrolled| Ending::Uncontrolled(what).text();
        assert!(start(me) > 0);
        generated(me);
        keep(me, "backtrace:\n  earlier\n");
        assert_eq!(
            raise(Uncontrolled::Fiber).as_deref(),
            Some(Uncontrolled::Fiber.message())
        );
        // With `CHEBY_BACKTRACE=1` the raise kept its own backtrace;
        // without it, nothing: either way not the earlier one.
        let marked = case_backtrace(me);
        assert_ne!(marked.as_deref(), Some("backtrace:\n  earlier\n"));
        keep(me, "backtrace:\n  marked\n");
        assert_eq!(
            raise(Uncontrolled::Timer).as_deref(),
            Some(Uncontrolled::Timer.message()),
            "a case with an ending still panics"
        );
        keep(me, "backtrace:\n  later\n");
        let kept = marked.unwrap_or_else(|| String::from("backtrace:\n  marked\n"));
        assert_eq!(case_backtrace(me), Some(kept.clone()));
        assert_eq!(end_case(me), status::ENDED, "the first ending stays");
        assert_eq!(last_ending(me), shown(Uncontrolled::Fiber));
        assert_eq!(last_backtrace(me), Some(kept));
        generated(me);
        skip(me);
        assert_eq!(
            raise(Uncontrolled::Socket).as_deref(),
            Some(Uncontrolled::Socket.message())
        );
        assert_eq!(end_case(me), status::SKIPPED | status::ENDED);
        assert_eq!(last_ending(me), shown(Uncontrolled::Socket));
        generated(me);
        assert_eq!(
            raise(Uncontrolled::Timer).as_deref(),
            Some(Uncontrolled::Timer.message())
        );
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(last_ending(me), shown(Uncontrolled::Timer));
        generated(me);
        assert_eq!(end_case(me), 0, "an ending does not outlive its case");
        assert_eq!(last_ending(me), "");
        end(me);
    });
}

/// D-1997, D-2007, D-2049, D-2215: on the thread backend, which has no
/// simulated network until M6, `net::listen`, `net::connect` and the TLS
/// connect inside a case each panic with the socket's text at an unknown
/// location, before any socket is made, and the first marks the case: its
/// ending is the socket's panic, though the guard caught it and the body
/// went on, and a later one keeps it. The panic is raised in runtime code,
/// so its backtrace is the no-frames line (D-2007), which
/// `cut_at_case_scope` keeps; the runtime's own tests never read
/// `CHEBY_BACKTRACE`, so no backtrace is kept here, and
/// `a_socket_on_the_thread_backend_keeps_the_no_frames_backtrace` turns
/// capture on to see it.
#[test]
fn a_socket_on_the_thread_backend_ends_its_case() {
    use crate::net::{cheby_net_sys_connect, cheby_net_sys_connect_tls, cheby_net_sys_listen};
    on_entry(|me| {
        assert!(
            me.sched.runtime().is_none(),
            "an isolated entry has no runtime"
        );
        let ctx = ctx_of(me);
        let host = values::string("127.0.0.1");
        assert!(start(me) > 0);
        generated(me);
        let mut raised = Vec::new();
        // SAFETY: the running fiber's context and a live string, borrowed.
        unsafe { cheby_net_sys_listen(ctx, host, 0) };
        raised.push(raised_message(me));
        // SAFETY: as above.
        unsafe { cheby_net_sys_connect(ctx, host, 1) };
        raised.push(raised_message(me));
        // SAFETY: as above.
        unsafe { cheby_net_sys_connect_tls(ctx, host, 1) };
        raised.push(raised_message(me));
        let socket = Some(Uncontrolled::Socket.message().to_owned());
        assert_eq!(raised, [socket.clone(), socket.clone(), socket]);
        assert!(case_open(me), "the panic leaves the case to the runner");
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(
            last_ending(me),
            Ending::Uncontrolled(Uncontrolled::Socket).text()
        );
        assert_eq!(last_backtrace(me), None);
        end(me);
        release(host);
    });
}

/// D-2007, D-2215: with the backtrace on, the socket panic of the thread
/// backend keeps the no-frames line as its case's backtrace. The panic is
/// raised in runtime code, before any socket is made, so no frame of Cheby
/// code is walked, and `cut_at_case_scope` keeps the line as it is. The
/// test turns capture on for its own process
/// (`backtrace::turn_on_for_this_process`), since the runtime's tests never
/// read `CHEBY_BACKTRACE` and nextest runs each test in a process of its
/// own.
#[test]
fn a_socket_on_the_thread_backend_keeps_the_no_frames_backtrace() {
    use crate::net::cheby_net_sys_connect;
    crate::backtrace::turn_on_for_this_process();
    on_entry(|me| {
        assert!(
            me.sched.runtime().is_none(),
            "an isolated entry has no runtime"
        );
        let ctx = ctx_of(me);
        let host = values::string("127.0.0.1");
        assert!(start(me) > 0);
        generated(me);
        // SAFETY: the running fiber's context and a live string, borrowed.
        unsafe { cheby_net_sys_connect(ctx, host, 1) };
        assert_eq!(
            raised_message(me),
            Some(Uncontrolled::Socket.message().to_owned())
        );
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(
            last_backtrace(me),
            Some(format!("backtrace:\n{}\n", crate::backtrace::NO_FRAMES))
        );
        end(me);
        release(host);
    });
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

/// D-2036, D-2071: on the thread backend, which has no controlled cases
/// until M6, a `select` in a case with a timer arm that is pending (one
/// second) or never ends fails the case with wave 1's panic, even when its
/// receive arm is ready, and takes nothing; `select_now` with a pending
/// timer arm and a `select` whose only timer arm has elapsed do not panic.
/// Outside the case the same selects work as before. On a runtime a select
/// in a case arms its timer on the case's heap (`select_tests`).
#[test]
fn a_select_with_a_pending_timer_arm_panics_in_a_case_on_the_thread_backend() {
    let domain = Domain::new();
    let config = EntryConfig {
        domain: Arc::clone(&domain),
        ..EntryConfig::new(EntryMode::Test)
    };
    on_entry_with(&config, |me| {
        let (raised, now, zero, made) = in_a_case(me, || {
            // The channel and the selectors are made in the case, since one
            // made outside it may not be used inside (D-2055); outside the
            // case nothing is checked.
            let (tx, rx) = new_channel(me, 1);
            assert_eq!(
                send_on(me, tx, values::int_word(5)),
                Some(Ok(values::nil()))
            );
            let pending = selector_of(me, 1, 0, Some(rx));
            let endless = selector_of(me, i64::MAX, 999_999_999, None);
            let elapsed = selector_of(me, 0, 0, None);
            let alone = selector_of(me, 1, 0, None);
            let made = [pending, endless, elapsed, alone, tx, rx];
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
                (raised, now, zero, made)
            }
        });
        let [pending, endless, elapsed, alone, tx, rx] = made;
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
    });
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
    // No opener: the no-frames line of an uncontrolled panic (D-2007), and a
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

/// D-2053, D-2009's second part: a backtrace of a panic raised on a
/// detached member loses only the outer frames of `std::property`,
/// `std::random` and `std::fiber`, up to the first frame of other code,
/// each with its fold line; the walk's last line stays. A walk that ends in
/// a cap, one with nothing but those frames, and the no-frames line are
/// kept whole.
#[test]
fn a_detached_members_backtrace_loses_only_the_runners_outer_frames() {
    let outside = "  <called from outside Cheby code>\n";
    let own = "  in demo::small at a.cheby:2:10\n  in demo::main::{fn#1} at a.cheby:9:5\n";
    let runner = "  in std::fiber::spawn_detached::{fn#0}\n  in std::fiber::run\n  \
                  in std::fiber::run\n  in std::fiber::run\n  (repeated 2 more times)\n";
    let cut = |text: &str| String::from(cut_outer_runner_frames(&format!("backtrace:\n{text}")));
    assert_eq!(
        cut(&format!("{own}{runner}{outside}")),
        format!("backtrace:\n{own}{outside}")
    );
    assert_eq!(cut(&format!("{own}{runner}")), format!("backtrace:\n{own}"));
    // Frames of those modules that the fiber's own code called stay, and
    // so does everything when the fiber's closure is outermost.
    let called = "  in std::fiber::raise\n  in demo::main::{fn#1} at a.cheby:9:5\n";
    for text in [format!("{own}{outside}"), format!("{called}{outside}")] {
        assert_eq!(cut(&text), format!("backtrace:\n{text}"));
    }
    for text in [
        format!("{own}{runner}  (12 more frames)\n  (more frames not walked)\n"),
        format!("{runner}{outside}"),
        "  <no frames: the panic was raised in runtime code>\n".to_owned(),
    ] {
        assert_eq!(cut(&text), format!("backtrace:\n{text}"), "{text}");
    }
}

/// D-1999, D-2009: a case keeps its panic's backtrace cut, and a text
/// without the opener's frame unchanged.
#[test]
fn a_case_keeps_its_backtrace_cut() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        keep(
            me,
            "backtrace:\n  in demo::small at a.cheby:2:10\n  in std::fiber::scope\n  \
             in std::property::run_body\n  in std::property::confirm\n",
        );
        assert_eq!(
            case_backtrace(me).as_deref(),
            Some("backtrace:\n  in demo::small at a.cheby:2:10\n")
        );
        keep(me, "backtrace:\n  later\n");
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
    let scope = body.find("fiber::scope(fn(_) {").expect(body);
    let inside = body.get(scope..).unwrap();
    let enter = inside.find("sys_case_enter()").expect(body);
    let generator = inside.find("random::with_generator(").expect(body);
    assert!(
        enter < generator,
        "the scope is marked first (D-2039): {body}"
    );
}

// ---------------------------------------------------------------------
// The case object, the case word and the members (D-2038, D-2040)

/// Runs `body` on a fiber that `me` spawns as `sched::create_fiber`
/// makes every fiber, ends it as a base frame does
/// (`property::release`), and yields until it has ended; returns what
/// `body` returned.
fn on_a_spawned_fiber<T: Send + 'static>(
    me: &ExecCtx,
    body: impl FnOnce(&ExecCtx) -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    testing::spawn(me, false, move |fiber| {
        let value = body(fiber);
        super::release(fiber);
        tx.send(value).unwrap();
    });
    loop {
        match rx.try_recv() {
            Ok(value) => return value,
            Err(_) => testing::yield_turn(me),
        }
    }
}

/// The numbers of the members of the fiber's case, in order; none
/// without a case.
fn member_numbers(me: &ExecCtx) -> Vec<u32> {
    case_seen(me).map_or_default(|seen| seen.members.iter().map(|&(number, _)| number).collect())
}

/// Whether a stream is current after `context::enter` of the empty
/// context on `me`: a derived one inside a case (D-1961), none outside.
fn enter_of_empty_derives(me: &ExecCtx) -> bool {
    // SAFETY: the running fiber's context.
    let empty = unsafe { context::cheby_context_sys_empty(ctx_of(me)) };
    // SAFETY: a live context, borrowed.
    let outer = unsafe { context::enter(me, empty) };
    let derived = context::stream_parts(me).0.0;
    // SAFETY: what `enter` returned, after the body.
    unsafe { context::leave(me, outer) };
    release(empty);
    derived
}

/// D-2038: the body's fiber gets the case's id as its case word when the
/// case begins, as member 1 and the acting one, and loses it when the case
/// ends, by `end_case` or by the run's end; a run between its cases has
/// none. Every case has a new id, and the world and the timer-race flag of
/// `sys_case_begin` are the case's.
#[test]
fn a_case_word_lives_from_the_begin_to_the_end_of_its_case() {
    on_entry(|me| {
        assert_eq!(me.sched.case(), 0);
        assert!(start(me) > 0);
        assert_eq!(me.sched.case(), 0, "a run between its cases");
        assert!(!derives_stream(me));
        generated(me);
        let first = me.sched.case();
        assert_ne!(first, 0);
        assert_eq!(case_id(me), first);
        assert_eq!(
            case_seen(me),
            Some(Seen {
                members: vec![(1, Phase::Acting)],
                acting: Some(1),
                mode: CaseMode::Controlled,
                world: World::default(),
                entered: false,
                closed: false,
            })
        );
        assert!(derives_stream(me));
        let case = case_ref(me).unwrap();
        end_case(me);
        assert_eq!(me.sched.case(), 0);
        assert_eq!(case_seen(me), None);
        assert!(has_closed(&case), "{:?}", case.seen());
        assert!(!derives_stream(me));
        let flags = CaseFlags {
            render: false,
            keep_output: true,
            races: true,
            faults: false,
        };
        begin_case(me, Mode::Lenient, vec![0, 0], vec![2, 0, 1], 0, flags);
        let second = me.sched.case();
        assert!(second > first, "ids are never reused");
        assert_eq!(
            case_seen(me).unwrap().world,
            World {
                mode: Mode::Lenient,
                prefix: vec![2, 0, 1],
                stream: 0,
                render: false,
                races: true,
                faults: false,
            }
        );
        let case = case_ref(me).unwrap();
        end(me);
        assert_eq!(me.sched.case(), 0, "the run's end closes its open case");
        assert_eq!(case_seen(me), None);
        assert!(has_closed(&case), "{:?}", case.seen());
    });
}

/// D-2047: the last case keeps the world choices it recorded, for the
/// token and the shrinker (`sys_run_world`): one per decision with two
/// candidates or more, zeros included; a case with no such decision records
/// none. A strict replay that leaves non-zero world choices unread cannot be
/// followed, and one that leaves only zeros can. The next case clears them.
#[test]
fn the_last_case_keeps_its_world_choices() {
    on_entry(|me| {
        assert!(start(me) > 0);
        assert_eq!(last_world(me), Vec::<i64>::new(), "no case ended yet");
        begin_case(
            me,
            Mode::Strict,
            vec![4],
            vec![0, 3, 0],
            0,
            CaseFlags::default(),
        );
        assert!(note(me, read(me, 9)));
        let case = case_ref(me).unwrap();
        assert_eq!(case.decide_now(1), 0, "one candidate reads nothing");
        assert_eq!([4, 4, 4].map(|n| case.decide_now(n)), [0, 3, 0]);
        assert_eq!(end_case(me), 0);
        assert_eq!(last_world(me), [0, 3, 0]);
        assert_eq!(last_record(me), [4]);
        let strict = |world: Vec<i64>| {
            begin_case(me, Mode::Strict, Vec::new(), world, 0, CaseFlags::default());
            let read = case_ref(me).unwrap().decide_now(2);
            (read, end_case(me))
        };
        assert_eq!(strict(vec![1, 2]), (1, status::UNREAD));
        assert_eq!(strict(vec![1, 0, 0]), (1, 0), "only zeros are left");
        assert_eq!(last_world(me), [1]);
        generated(me);
        assert_eq!(last_world(me), Vec::<i64>::new(), "the next case clears it");
        assert_eq!(end_case(me), 0);
        assert_eq!(last_world(me), Vec::<i64>::new());
        end(me);
    });
}

/// D-2047: a world choice past the end of the prefix reads 0 in every mode
/// and is recorded; one above its bound is read as the bound, and a strict
/// replay marks it as an overrun.
#[test]
fn world_choices_clamp_overrun_and_read_zero_past_the_end() {
    on_entry(|me| {
        assert!(start(me) > 0);
        let replay = |mode, world: Vec<i64>, decisions: &[usize]| {
            begin_case(me, mode, Vec::new(), world, 0, CaseFlags::default());
            let case = case_ref(me).unwrap();
            let read: Vec<usize> = decisions.iter().map(|&n| case.decide_now(n)).collect();
            (read, end_case(me), last_world(me))
        };
        assert_eq!(
            replay(Mode::Lenient, vec![5, 1], &[3, 2, 2]),
            (vec![2, 1, 0], 0, vec![2, 1, 0]),
            "lenient: clamped, then 0 past the end"
        );
        assert_eq!(
            replay(Mode::Strict, vec![5], &[3]),
            (vec![2], status::OVERRUN, vec![2]),
            "strict: above the bound is an overrun"
        );
        assert_eq!(
            replay(Mode::Strict, vec![1], &[2, 2, 2]),
            (vec![1, 0, 0], 0, vec![1, 0, 0]),
            "strict: 0 past the end"
        );
        end(me);
    });
}

/// D-2037: every decision counts, one with a single candidate too, and
/// records nothing; a pick with no candidate is no decision. The decision
/// after the 100,000th ends the case with the limit, which no other
/// ending replaces, and the case then counts nothing more (D-2050).
#[test]
fn the_limit_ends_a_case_at_its_decision_100001() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        let case = case_ref(me).unwrap();
        assert_eq!(case.decide_now(0), 0);
        assert_eq!(case.walked(), (Vec::new(), 0), "no candidate, no decision");
        for _ in 0..crate::sched::case::MAX_DECISIONS {
            assert_eq!(case.decide_now(1), 0);
        }
        assert_eq!(case.walked(), (Vec::new(), 100_000));
        assert_eq!(case.ending(), None, "100,000 decisions are allowed");
        assert_eq!(case.decide_now(1), 0);
        assert_eq!(case.ending(), Some(Ending::Limit));
        assert_eq!(case.seen().mode, CaseMode::Draining);
        assert!(!case.end_now(Ending::Deadlock(String::from("later"))));
        assert_eq!(case.decide_now(3), 0, "a draining case takes the first");
        assert_eq!(case.walked(), (Vec::new(), 100_001), "and counts nothing");
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(last_ending(me), "case did not finish in 100000 decisions");
        assert_eq!(last_backtrace(me), None, "the limit keeps no backtrace");
        end(me);
    });
}

/// D-2046: a generated case's walk follows its stream: two cases of one
/// stream make the same choices, and the first option is taken about three
/// times in four; the walk takes nothing from the drawn stream.
#[test]
fn the_walk_of_a_generated_case_follows_its_stream() {
    on_entry(|me| {
        assert!(start(me) > 0);
        let walk = |stream: u64| {
            begin_case(
                me,
                Mode::Generate,
                Vec::new(),
                Vec::new(),
                stream,
                CaseFlags::default(),
            );
            let case = case_ref(me).unwrap();
            let choices: Vec<usize> = (0..400).map(|_| case.decide_now(3)).collect();
            assert_eq!(end_case(me), 0);
            assert_eq!(
                last_world(me),
                choices
                    .iter()
                    .map(|&c| i64::try_from(c).unwrap())
                    .collect::<Vec<_>>()
            );
            choices
        };
        let first = walk(0x1234_5678);
        assert_eq!(walk(0x1234_5678), first, "one stream, one walk");
        assert_ne!(walk(0x8765_4321), first, "another stream walks otherwise");
        let stays = first.iter().filter(|&&choice| choice == 0).count();
        assert!((250..=380).contains(&stays), "{stays} of 400 stayed");
        assert!(first.iter().all(|&choice| choice < 3));
        end(me);
    });
}

/// D-2049, D-2050, D-2053: the first ending wins and freezes the world: the
/// case then takes the first candidate, records and counts nothing, and its
/// report keeps no backtrace for a deadlock.
#[test]
fn the_first_ending_wins_and_the_case_drains() {
    on_entry(|me| {
        assert!(start(me) > 0);
        begin_case(
            me,
            Mode::Strict,
            Vec::new(),
            vec![2],
            0,
            CaseFlags::default(),
        );
        let case = case_ref(me).unwrap();
        assert_eq!(case.decide_now(3), 2);
        keep(me, "backtrace:\n  body\n");
        let blocked =
            String::from("all fibers are blocked\n  blocked in channel::receive at a:1:1");
        assert!(case.end_now(Ending::Deadlock(blocked.clone())));
        assert!(!case.end_now(Ending::Limit), "the first ending wins");
        assert!(!case.end_now(Ending::Uncontrolled(Uncontrolled::Socket)));
        assert_eq!(case.decide_now(3), 0);
        assert_eq!(case.walked(), (vec![2], 1));
        keep(me, "backtrace:\n  after\n");
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(last_ending(me), blocked);
        assert_eq!(last_backtrace(me), None);
        end(me);
    });
}
/// Whether `case` has closed: it is marked closed, no fiber is left in its
/// list (the body's fiber left at the close) and its scope is dropped.
fn has_closed(case: &CaseRef) -> bool {
    let seen = case.seen();
    seen.closed && seen.members.is_empty() && !seen.entered && case.scope().is_none()
}

/// D-1962, D-2045, D-2220: the flags of `sys_case_begin` are bits 1, 2, 4
/// and 8, and any other bit is refused; bit 8 is the case's world's
/// network faults.
#[test]
fn the_flags_of_a_case_are_four_bits() {
    assert_eq!(CaseFlags::from_bits(0), Some(CaseFlags::default()));
    assert_eq!(
        CaseFlags::from_bits(5),
        Some(CaseFlags {
            render: true,
            keep_output: false,
            races: true,
            faults: false,
        })
    );
    assert_eq!(
        CaseFlags::from_bits(2),
        Some(CaseFlags {
            render: false,
            keep_output: true,
            races: false,
            faults: false,
        })
    );
    let faults = CaseFlags::from_bits(8);
    assert_eq!(
        faults,
        Some(CaseFlags {
            render: false,
            keep_output: false,
            races: false,
            faults: true,
        })
    );
    assert_eq!(
        CaseFlags::from_bits(15).map(|flags| flags.faults),
        Some(true)
    );
    assert_eq!(CaseFlags::from_bits(16), None);
    assert_eq!(CaseFlags::from_bits(-1), None);
    on_entry(move |me| {
        assert!(start(me) > 0);
        begin_case(
            me,
            Mode::Generate,
            Vec::new(),
            Vec::new(),
            0,
            faults.unwrap(),
        );
        let world = case_seen(me).unwrap().world;
        assert_eq!(
            world,
            World {
                faults: true,
                ..World::default()
            }
        );
        end(me);
    });
}

/// D-2039: `sys_case_enter`, first in the body of the runner's scope,
/// records that scope, the fiber's innermost, as the case's, and not a
/// scope around it; the case's close drops it. The word is set before the
/// scope opens.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_case_scope_is_the_scope_that_enters_the_case() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        let outer = open_scope(me);
        let around = me.conc.innermost_scope().unwrap();
        assert!(start(me) > 0);
        generated(me);
        assert_ne!(me.sched.case(), 0, "the word is set before the scope opens");
        let case = case_ref(me).unwrap();
        let body = open_scope(me);
        let innermost = me.conc.innermost_scope().unwrap();
        enter_case(me);
        let recorded = case.scope().unwrap();
        assert!(Arc::ptr_eq(&recorded, &innermost), "the body's scope");
        assert!(!Arc::ptr_eq(&recorded, &around), "not the scope around it");
        drop((recorded, innermost, around));
        assert!(close_scope(me, body));
        assert!(case.seen().entered, "the scope stays until the case closes");
        end_case(me);
        assert!(has_closed(&case), "{:?}", case.seen());
        end(me);
        assert!(close_scope(me, outer));
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2038, D-2051: every way out of a case clears the body's case word and
/// closes the case (the body's fiber leaves its list and its scope goes):
/// `end_case`, the run's end with the case open, a scope's close that a
/// cancellation passed through when the scope is older than the run, the
/// same close when the case opened inside the scope, and the base frame of
/// a fiber that leaves its case open.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn every_end_of_a_case_clears_its_word_and_closes_it() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            let mut ends: Vec<(&str, u64, CaseRef)> = Vec::new();
            assert!(start(me) > 0);
            generated(me);
            let case = case_ref(me).unwrap();
            end_case(me);
            ends.push(("end_case", me.sched.case(), case));
            generated(me);
            let case = case_ref(me).unwrap();
            end(me);
            ends.push(("the run's end", me.sched.case(), case));
            let older = open_scope(me);
            assert!(start(me) > 0);
            generated(me);
            enter_case(me);
            let case = case_ref(me).unwrap();
            cancel_running_fiber_at_next_entry(me);
            assert!(testing::entry_check(me), "the cancellation is delivered");
            assert!(!close_scope(me, older));
            assert!(!holds_run(me), "the run that started inside goes");
            ends.push(("a close past an older scope", me.sched.case(), case));
            assert!(start(me) > 0);
            let inside = open_scope(me);
            generated(me);
            enter_case(me);
            let case = case_ref(me).unwrap();
            cancel_running_fiber_at_next_entry(me);
            assert!(testing::entry_check(me), "the cancellation is delivered");
            assert!(!close_scope(me, inside));
            assert!(holds_run(me), "the run stays");
            ends.push(("a close past a case opened inside", me.sched.case(), case));
            end(me);
            let (word, case) = on_a_spawned_fiber(me, |fiber| {
                assert!(start(fiber) > 0);
                generated(fiber);
                let case = case_ref(fiber).unwrap();
                super::release(fiber);
                (fiber.sched.case(), case)
            });
            ends.push(("the base frame", word, case));
            for (end, word, case) in ends {
                assert_eq!(word, 0, "the word after {end}");
                assert!(has_closed(&case), "the case after {end}: {:?}", case.seen());
            }
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2040, D-1813, D-1961: a fiber spawned inside a case is a member: it
/// has the case's word, reaches the run, so it labels the case and draws
/// into it, derives a stream at `context::enter` of a context without
/// one, and a property it starts is refused and not counted. Its end lets
/// only its own reference go: the run and the case stay open on the
/// body's fiber, and it leaves the case's list.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_fiber_spawned_in_a_case_is_a_member_of_it() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert_eq!(start(me), 1);
            begin(me, Mode::Generate, Vec::new(), 0, true, true);
            context::push_stream(me, true, 11);
            let id = me.sched.case();
            let seen = on_a_spawned_fiber(me, |member| {
                let word = member.sched.case();
                let numbers = member_numbers(member);
                let open = case_open(member);
                label(member, "member".to_owned());
                let draw = draw_begin(member);
                let noted = note(member, 5);
                draw_end(
                    member,
                    "  draw at a.cheby:3:1: 5".to_owned(),
                    "5".to_owned(),
                );
                let derived = enter_of_empty_derives(member);
                let refused = start(member);
                (word, numbers, open, draw, noted, derived, refused)
            });
            assert_eq!(seen, (id, vec![1, 2], true, 1, true, true, 0));
            assert!(holds_run(me), "a member's end does not close the run");
            assert!(group_running(me));
            assert_eq!(me.sched.case(), id);
            assert_eq!(
                case_seen(me).unwrap().members,
                [(1, Phase::Acting)],
                "the member left the case"
            );
            context::pop_stream(me);
            assert_eq!(end_case(me), 0);
            assert_eq!(last_labels(me), ["member"]);
            assert_eq!(last_record(me), [5]);
            assert_eq!(last_draws(me), "  draw at a.cheby:3:1: 5\n");
            end(me);
            assert_eq!(start(me), 2, "the member's start was not counted");
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2038, D-2040: a fiber that a member spawns is a member too, numbered
/// after it; a fiber spawned outside every case, before the property or
/// between its cases, has case word 0, holds no run and derives no stream.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_child_of_a_member_is_a_member_and_a_fiber_outside_a_case_is_none() {
    /// What a fiber outside every case sees: its word, whether it holds a
    /// run or a case, and whether it derives a stream.
    fn outside(fiber: &ExecCtx) -> (u64, bool, bool, bool) {
        let derived = enter_of_empty_derives(fiber);
        (
            fiber.sched.case(),
            holds_run(fiber),
            case_seen(fiber).is_some(),
            derived,
        )
    }
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            context::push_stream(me, true, 3);
            let before = on_a_spawned_fiber(me, outside);
            assert_eq!(before, (0, false, false, false), "before the property");
            assert!(start(me) > 0);
            generated(me);
            let id = me.sched.case();
            let (child, grandchild) = on_a_spawned_fiber(me, |member| {
                let grandchild = on_a_spawned_fiber(member, |fiber| {
                    label(fiber, "grandchild".to_owned());
                    let numbers = member_numbers(fiber);
                    (fiber.sched.case(), numbers, case_open(fiber))
                });
                (member.sched.case(), grandchild)
            });
            assert_eq!(child, id);
            assert_eq!(grandchild, (id, vec![1, 2, 3], true));
            assert_eq!(case_seen(me).unwrap().members, [(1, Phase::Acting)]);
            end_case(me);
            assert_eq!(last_labels(me), ["grandchild"]);
            let between = on_a_spawned_fiber(me, outside);
            assert_eq!(between, (0, false, false, false), "between the cases");
            end(me);
            context::pop_stream(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2040, D-2051: a member that outlives its case, because the finish's
/// fallback dissolved the case around it, sees no open case also once the
/// body's fiber has begun the next one: its property kernels raise the
/// cancellation, and it draws nothing into the next case.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_member_sees_only_its_own_case() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert!(start(me) > 0);
            generated(me);
            let mailbox = Arc::new(testing::Mailbox::default());
            let wakes = Arc::clone(&mailbox);
            let (tx, rx) = std::sync::mpsc::channel();
            testing::spawn(me, false, move |member| {
                // A wait that no cancellation breaks: the finish's fallback
                // leaves the member behind.
                wakes.receive(member);
                let ctx = Some(ctx_of(member));
                crate::unwind::guard::guarded(ctx, || case_open(member));
                let asked = matches!(take_unwound(member), Some(UnwindRecord::Cancel));
                crate::unwind::guard::guarded(ctx, || draw_begin(member));
                let drew = matches!(take_unwound(member), Some(UnwindRecord::Cancel));
                super::release(member);
                tx.send((asked, drew)).unwrap();
            });
            end_case(me);
            generated(me);
            mailbox.send(1, false);
            let seen = loop {
                match rx.try_recv() {
                    Ok(seen) => break seen,
                    Err(_) => testing::yield_turn(me),
                }
            };
            assert_eq!(seen, (true, true), "the member's kernels raised");
            assert!(!drawing(me), "the member started no draw");
            assert_eq!(end_case(me), 0);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2040, D-1966, D-1986: a member that opens a scope in its case and
/// closes it after an unwinding (a panic inside a draw) ends only its own
/// draw: the member, the body's fiber and the case keep the run, and the
/// case stays open.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_members_scope_close_ends_its_draw_and_leaves_the_case_open() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert_eq!(start(me), 1);
            generated(me);
            let id = me.sched.case();
            let seen = on_a_spawned_fiber(me, |member| {
                let scope = open_scope(member);
                let began = draw_begin(member);
                panic_with(member, "in a generator", None);
                let returned = close_scope(member, scope);
                (
                    began,
                    returned,
                    drawing(member),
                    holds_run(member),
                    case_open(member),
                )
            });
            assert_eq!(seen, (0, false, false, true, true));
            assert!(holds_run(me), "the body keeps the run");
            assert!(group_running(me));
            assert_eq!(me.sched.case(), id);
            assert!(case_open(me), "the case stays open");
            assert_eq!(draw_begin(me), 0, "the next draw starts");
            draw_end(me, String::new(), String::new());
            assert_eq!(end_case(me), 0);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2040, D-2051: a member whose case has ended, left behind by the
/// finish's fallback, changes nothing of the body's next case: a scope it
/// opened in its case and closes during a draw of the next case leaves
/// that draw running, and a fiber it spawns then joins no case, holds no
/// run and derives no stream, since the finish cleared its case word.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_member_of_an_ended_case_changes_nothing_of_the_next_case() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert!(start(me) > 0);
            generated(me);
            let opened = Arc::new(AtomicBool::new(false));
            let mailbox = Arc::new(testing::Mailbox::default());
            let (was_opened, wakes) = (Arc::clone(&opened), Arc::clone(&mailbox));
            let (tx, rx) = std::sync::mpsc::channel();
            testing::spawn(me, false, move |member| {
                let scope = open_scope(member);
                was_opened.store(true, Ordering::SeqCst);
                // A wait that no cancellation breaks: the finish's fallback
                // leaves the member behind.
                wakes.receive(member);
                let returned = close_scope(member, scope);
                let child = on_a_spawned_fiber(member, |fiber| {
                    let derived = enter_of_empty_derives(fiber);
                    (
                        fiber.sched.case(),
                        holds_run(fiber),
                        case_seen(fiber).is_some(),
                        derived,
                    )
                });
                super::release(member);
                tx.send((returned, child)).unwrap();
            });
            yield_until(me, || opened.load(Ordering::SeqCst));
            let first = case_ref(me).unwrap();
            end_case(me);
            generated(me);
            assert_eq!(draw_begin(me), 0);
            mailbox.send(1, false);
            let seen = loop {
                match rx.try_recv() {
                    Ok(seen) => break seen,
                    Err(_) => testing::yield_turn(me),
                }
            };
            assert_eq!(seen, (true, (0, false, false, false)));
            assert!(drawing(me), "the next case's draw still runs");
            draw_end(me, String::new(), String::new());
            assert!(first.seen().closed);
            assert_eq!(
                first.seen().members,
                [],
                "the spawned fiber did not join the ended case"
            );
            assert_eq!(end_case(me), 0);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2070, D-2102, D-2049, D-2050: an ending that comes while the body's fiber
/// unwinds from a panic waits for where that panic ends. When it ends the
/// body at the case's scope, the ending is dropped, and so is every later
/// one. When a scope of the body catches it, the ending is the case's
/// ending, and it cancels the case's scope, so the body does not go on past
/// the catch. An ending that came before the panic stays.
// @decisions: D-2070
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_bodys_own_panic_drops_only_the_endings_after_it() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        assert!(start(me) > 0);
        // The body's panic ends it at the case's scope.
        generated(me);
        let case = case_ref(me).unwrap();
        let scope = open_scope(me);
        enter_case(me);
        panic_with(me, "the body's", None);
        assert!(
            !case.end_now(Ending::Limit),
            "kept aside while the body unwinds"
        );
        assert!(!close_scope(me, scope));
        assert!(
            !case.end_now(Ending::Limit),
            "the body's panic is the ending"
        );
        assert_eq!(end_case(me), 0, "no ending");
        assert_eq!(last_ending(me), "");
        // A scope of the body catches the panic.
        generated(me);
        let case = case_ref(me).unwrap();
        let scope = open_scope(me);
        enter_case(me);
        let inner = open_scope(me);
        panic_with(me, "caught", None);
        assert!(
            !case.end_now(Ending::Limit),
            "kept aside while the body unwinds"
        );
        assert_eq!(case.ending(), None);
        assert!(!close_scope(me, inner));
        assert_eq!(
            case.ending(),
            Some(Ending::Limit),
            "the catch leaves the ending"
        );
        assert!(
            case.scope().unwrap().failing(),
            "the ending cancelled the case's scope"
        );
        assert!(
            crate::fiber_ops::detached_tests::unwinding(me),
            "the cancellation passed through the catch"
        );
        assert!(!close_scope(me, scope));
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(last_ending(me), Ending::Limit.text());
        // An ending before the body's panic stays.
        generated(me);
        let case = case_ref(me).unwrap();
        let scope = open_scope(me);
        enter_case(me);
        assert!(case.end_now(Ending::Limit));
        panic_with(me, "later", None);
        assert!(!close_scope(me, scope));
        assert_eq!(end_case(me), status::ENDED);
        assert_eq!(last_ending(me), Ending::Limit.text());
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2053: while a case has no ending, the backtrace it keeps is that of a
/// panic of the body's fiber only: a member's panic keeps none.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_members_panic_is_not_kept_as_the_cases_backtrace() {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, |me| {
        assert!(start(me) > 0);
        generated(me);
        on_a_spawned_fiber(me, |member| {
            keep(member, "backtrace:\n  member\n");
        });
        assert_eq!(case_backtrace(me), None, "a member's panic is not kept");
        keep(me, "backtrace:\n  body\n");
        assert_eq!(case_backtrace(me).as_deref(), Some("backtrace:\n  body\n"));
        end_case(me);
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2054, D-1966: a member that ends while its draw is open, as when its
/// generator panics or it is cancelled inside the draw, ends that draw with
/// it, so the body's next draw begins.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_member_that_ends_inside_its_draw_ends_the_draw() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert!(start(me) > 0);
            generated(me);
            assert_eq!(on_a_spawned_fiber(me, draw_begin), 0);
            assert!(!drawing(me), "the member's draw ended with it");
            assert_eq!(draw_begin(me), 0, "the body's next draw begins");
            draw_end(me, String::new(), String::new());
            end_case(me);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

// ---------------------------------------------------------------------
// The finish of a case (D-2051), its group (D-2040) and its detached
// fibers (D-2028)

/// The message and location of the panic that [`panic_on`] raises.
const DETACHED_FAILURE: (&str, &str) = ("a detached failure", "d.cheby:3:4");

/// Raises an `Explicit` panic on `me` as generated code does, with
/// [`DETACHED_FAILURE`]'s message and location; returns 0 with the flag
/// set.
fn panic_on(me: &ExecCtx) -> Word {
    let (text, place) = DETACHED_FAILURE;
    let message = values::string(text);
    let location = values::string(place);
    // SAFETY: the running fiber's context and live strings, borrowed.
    unsafe {
        crate::panic::cheby_rt_panic(ctx_of(me), PanicKind::Explicit.code(), message, location);
    }
    release(message);
    release(location);
    0
}

/// Waits for a cancellation with entry checks, passing the turn of its
/// case between them (D-2041), as a member of a case must, since a plain
/// requeue keeps the turn; returns 0 with the flag set.
fn until_cancelled_in_a_case(me: &ExecCtx) -> Word {
    while !testing::entry_check(me) {
        testing::yield_turn(me);
    }
    0
}

/// Spawns, from the body of `me`'s open case, a detached fiber that waits
/// for its cancellation ([`until_cancelled_in_a_case`]) and then sets the
/// flag returned, and lets it start: a detached fiber that has not started
/// when the finish cancels its base never calls its function (D-800).
fn detach_until_cancelled(me: &ExecCtx) -> Arc<AtomicBool> {
    let started = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (starts, flag) = (Arc::clone(&started), Arc::clone(&done));
    detach(me, move |member| {
        starts.store(true, Ordering::SeqCst);
        let word = until_cancelled_in_a_case(member);
        flag.store(true, Ordering::SeqCst);
        word
    });
    yield_until(me, || started.load(Ordering::SeqCst));
    done
}

/// D-2051, D-2040, D-1839, D-1964, D-669: a detached fiber that a case
/// spawns joins the case's group, never the test's, and the case's finish
/// cancels it through its base and waits for it: when `sys_case_end`
/// returns, it has ended and the case's group is empty and unregistered.
/// The case's group shares the test's property home, so the property is
/// counted on the test's group, and the finish is no teardown, so drop
/// functions run in it. At 1, 2 and 4 workers.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_fiber_of_a_case_ends_with_it() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let registered = runtime.registered_groups();
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let test = Arc::clone(&group);
        let torn = Arc::new(AtomicBool::new(true));
        let tearing = Arc::clone(&torn);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            generated(me);
            let case_group = me.conc.group().unwrap();
            assert!(!Arc::ptr_eq(&case_group, &test), "the case has a group");
            assert!(Arc::ptr_eq(
                case_group.property_home(),
                test.property_home()
            ));
            let started = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicBool::new(false));
            let (starts, flag) = (Arc::clone(&started), Arc::clone(&done));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                let word = until_cancelled_in_a_case(member);
                let group = member.conc.group().unwrap();
                tearing.store(group.tearing_down(), Ordering::SeqCst);
                flag.store(true, Ordering::SeqCst);
                word
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            assert_eq!(case_group.live(), 1);
            assert_eq!(test.live(), 0, "the test's group holds no fiber of a case");
            end_case(me);
            assert!(done.load(Ordering::SeqCst), "the finish waited for it");
            assert_eq!(case_group.live(), 0);
            let back = me.conc.group().unwrap();
            assert!(Arc::ptr_eq(&back, &test), "the group is the test's again");
            end(me);
            assert_eq!(start(me), 2, "the property was counted on the test's group");
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        assert!(!torn.load(Ordering::SeqCst), "the finish is no teardown");
        assert_eq!(
            runtime.registered_groups(),
            registered.saturating_add(1),
            "only the test's group stays registered, at {threads} workers"
        );
        assert_eq!(runtime.timers_armed(), 0, "the fallback timer is gone");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2028, D-2049, D-2053, D-669: a detached fiber's panic ends its case at
/// once: the case's ending is the panic as `fiber::show` gives it, and the
/// panic is not printed, even for a case that writes to the test's
/// capture. At 1, 2 and 4 workers.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_ends_its_case_and_is_not_printed() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, true);
            let case = case_ref(me).unwrap();
            detach(me, panic_on);
            yield_until(me, || case.ending().is_some());
            let status = end_case(me);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        let (text, place) = DETACHED_FAILURE;
        assert_eq!(
            seen.lock().take(),
            Some((status::ENDED, format!("panicked at {place}:\n{text}")))
        );
        let printed = capture.take().into_iter().any(|chunk| match chunk {
            capture::Chunk::Write(_, bytes) => String::from_utf8_lossy(&bytes).contains("panicked"),
            capture::Chunk::Flush => false,
        });
        assert!(!printed, "a detached panic of a case was printed");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2051, D-786, D-833: a member that blocks in a system call while the
/// case drains, as a `@blocking` call reached before an entry check does,
/// cannot be stopped: the finish's fallback dissolves the case and goes
/// on, and the fiber is counted on the test's group, whose teardown adds it
/// to `skipped`, so the host skips the test's leak check.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_member_blocked_in_a_system_call_is_skipped_by_the_finish() {
    let runtime = runtime(2);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let gate = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (gate_of_member, finished_by_member) = (Arc::clone(&gate), Arc::clone(&finished));
    let outcome = root_in(&runtime, &domain, &group, move |me| {
        assert!(start(me) > 0);
        generated(me);
        let case = case_ref(me).unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let ending = Arc::new(AtomicBool::new(false));
        let (starts, ends) = (Arc::clone(&started), Arc::clone(&ending));
        detach(me, move |member| {
            starts.store(true, Ordering::SeqCst);
            yield_until(member, || ends.load(Ordering::SeqCst));
            // Blocked inline in a system call, with D-786's mark.
            member.sched.set_blocking(true);
            while !gate_of_member.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            member.sched.set_blocking(false);
            finished_by_member.store(true, Ordering::SeqCst);
            values::nil()
        });
        yield_until(me, || started.load(Ordering::SeqCst));
        ending.store(true, Ordering::SeqCst);
        end_case(me);
        assert_eq!(case.seen().mode, CaseMode::Dissolved);
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    assert!(
        !finished.load(Ordering::SeqCst),
        "the member is still blocked"
    );
    let report = runtime.teardown(&group);
    assert_eq!(report.skipped, 1, "the fiber the finish left is skipped");
    gate.store(true, Ordering::SeqCst);
    let started = std::time::Instant::now();
    while !finished.load(Ordering::SeqCst) {
        assert!(started.elapsed() < testing::hang(), "the member hung");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// The four ends of a run (D-2051): `sys_case_end`, the property's end
/// with its case open (`close_run`), a scope's close that an unwinding
/// passes through after the property started in it (`restore_cold`), and
/// the base frame of a fiber that ends with its run open
/// (`release_cold`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunEnd {
    CaseEnd,
    PropertyEnd,
    ScopeClose,
    BaseFrame,
}

/// A case, the flag of its detached fiber and the case's group, read once
/// the run has ended.
type Ended = (CaseRef, Arc<AtomicBool>, Arc<DetachedGroup>);

/// Opens a case on `me` with a detached fiber that waits for its
/// cancellation and ends the run as `end_kind` says; for
/// [`RunEnd::BaseFrame`] the caller's base frame ends it.
fn end_a_run(me: &ExecCtx, end_kind: RunEnd) -> Ended {
    let scope = (end_kind == RunEnd::ScopeClose).then(|| open_scope(me));
    assert!(start(me) > 0);
    generated(me);
    let case = case_ref(me).unwrap();
    let case_group = me.conc.group().unwrap();
    let done = detach_until_cancelled(me);
    match (end_kind, scope) {
        (RunEnd::CaseEnd, _) => {
            end_case(me);
            end(me);
        }
        (RunEnd::PropertyEnd, _) => end(me),
        (RunEnd::ScopeClose, Some(scope)) => {
            panic_with(me, "the body unwinds", None);
            assert!(!close_scope(me, scope), "the scope keeps the panic");
            // SAFETY: the running fiber's context, right after a failed close.
            release(unsafe { cheby_fiber_take_failure(ctx_of(me)) });
        }
        (RunEnd::ScopeClose, None) | (RunEnd::BaseFrame, _) => {}
    }
    (case, done, case_group)
}

/// D-2051, D-2052, D-2040: each of the four ends of a run reaches the
/// finish: the case's detached fiber is cancelled and waited for, the case
/// closes and releases its open-case token, so the monitor surveys the
/// domain again, its group is empty and unregistered, and no fallback
/// timer is left.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn every_end_of_a_run_finishes_its_case() {
    let ends = [
        RunEnd::CaseEnd,
        RunEnd::PropertyEnd,
        RunEnd::ScopeClose,
        RunEnd::BaseFrame,
    ];
    for end_kind in ends {
        let runtime = runtime(2);
        let registered = runtime.registered_groups();
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let seen: Arc<Mutex<Option<Ended>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            if end_kind != RunEnd::BaseFrame {
                *kept.lock() = Some(end_a_run(me, end_kind));
                return 1;
            }
            // A fiber of the test whose base frame ends its run.
            let scope = open_scope(me);
            let fiber = spawn_into(me, scope, move |child| {
                *kept.lock() = Some(end_a_run(child, RunEnd::BaseFrame));
                values::nil()
            });
            assert!(close_scope(me, scope));
            release(fiber);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{end_kind:?}");
        let (case, done, case_group) = seen.lock().take().unwrap();
        assert!(done.load(Ordering::SeqCst), "{end_kind:?}: the fiber ended");
        assert!(!case.holds_token(), "{end_kind:?}: the token is released");
        assert!(case.seen().closed, "{end_kind:?}");
        assert_eq!(case_group.live(), 0, "{end_kind:?}");
        drop((case, case_group));
        assert_eq!(
            runtime.registered_groups(),
            registered.saturating_add(1),
            "{end_kind:?}: the case's group is unregistered"
        );
        assert_eq!(runtime.timers_armed(), 0, "{end_kind:?}");
        assert!(!group.property_home().running(), "{end_kind:?}");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{end_kind:?}");
    }
}

/// D-2051: a property kernel on a detached member of a case that has
/// ended, `assume`'s and `label`'s question and a label itself, raises
/// the cancellation that the finish began, instead of a broken invariant.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_property_kernel_on_a_member_after_the_end_raises_the_cancellation() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let raised: Arc<Mutex<Vec<bool>>> = Arc::default();
        let seen = Arc::clone(&raised);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            generated(me);
            let started = Arc::new(AtomicBool::new(false));
            let ended = Arc::new(AtomicBool::new(false));
            let (starts, after) = (Arc::clone(&started), Arc::clone(&ended));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                yield_until(member, || after.load(Ordering::SeqCst));
                let ctx = Some(ctx_of(member));
                let open = crate::unwind::guard::guarded(ctx, || case_open(member));
                let first = matches!(take_unwound(member), Some(UnwindRecord::Cancel));
                crate::unwind::guard::guarded(ctx, || label(member, "late".to_owned()));
                let second = matches!(take_unwound(member), Some(UnwindRecord::Cancel));
                seen.lock().extend([!open && first, second]);
                values::nil()
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            ended.store(true, Ordering::SeqCst);
            end_case(me);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        assert_eq!(*raised.lock(), [true, true], "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2051, review finding 13: the last member's leave races the body's
/// park in the finish and its fallback timer, at eight workers, with and
/// without the migration stress mode. The members are alive when the body
/// reaches the finish, waiting for the cancellation that the finish's
/// step 2 sends, so the body parks while the last of them leaves on
/// another worker. Every finish returns once the case's group is empty,
/// the parks are counted and each was woken once, by the last leave or by
/// the fallback, no finish dissolved its case, and every case's group is
/// unregistered.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_finish_wakes_on_the_last_leave_at_eight_workers() {
    const CASES: usize = 100;
    for stress in [false, true] {
        let runtime = testing::tuned(8, stress, true);
        let registered = runtime.registered_groups();
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let seen: Arc<Mutex<Vec<FinishSeen>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            for round in 0..CASES {
                generated(me);
                let case = case_ref(me).unwrap();
                let case_group = me.conc.group().unwrap();
                let members = (round % 3).saturating_add(1);
                let started = Arc::new(AtomicUsize::new(0));
                for _ in 0..members {
                    let starts = Arc::clone(&started);
                    detach(me, move |member| {
                        starts.fetch_add(1, Ordering::SeqCst);
                        until_cancelled_in_a_case(member)
                    });
                }
                yield_until(me, || started.load(Ordering::SeqCst) == members);
                end_case(me);
                assert_eq!(case_group.live(), 0, "round {round}");
                kept.lock().push(case.finish_seen());
            }
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "stress {stress}");
        let seen = std::mem::take(&mut *seen.lock());
        assert_eq!(seen.len(), CASES, "stress {stress}");
        let parks: u32 = seen.iter().map(|finish| finish.parks).sum();
        let by_leave: u32 = seen.iter().map(|finish| finish.by_leave).sum();
        let by_fallback: u32 = seen.iter().map(|finish| finish.by_fallback).sum();
        assert!(parks > 0, "no finish parked, stress {stress}");
        assert!(by_leave > 0, "no last leave woke a finish, stress {stress}");
        assert_eq!(
            by_leave.saturating_add(by_fallback),
            parks,
            "a park was woken twice or not at all, stress {stress}"
        );
        assert!(
            seen.iter().all(|finish| !finish.dissolved),
            "a finish dissolved its case, stress {stress}: {seen:?}"
        );
        assert_eq!(
            runtime.registered_groups(),
            registered.saturating_add(1),
            "stress {stress}"
        );
        assert_eq!(runtime.timers_armed(), 0, "stress {stress}");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "stress {stress}");
    }
}

/// What [`an_outside_cancellation_ends_a_detached_member_that_keeps_the_turn`]
/// reads of its case: whether the member ended, the ending and the mode.
type Drained = (bool, Option<Ending>, CaseMode);

/// D-2058, D-2050: a cancellation from outside a case reaches the case's
/// detached fibers. A detached member that keeps the turn once the case
/// drains, passing decisions and never parking, as one that polls a
/// channel with `channel::receive_now` does, is cancelled by the first of
/// its decisions that finds the case's scope being cancelled, so the
/// body's fiber acts again and its run ends. The case records no ending.
/// Before the cancellation the member passes its turn, so the case reaches
/// no limit. At 2 and 8 workers, the second with and without the
/// migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn an_outside_cancellation_ends_a_detached_member_that_keeps_the_turn() {
    for (threads, stress) in [(2, false), (8, false), (8, true)] {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let seen: Arc<Mutex<Option<Drained>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().unwrap();
            let started = Arc::new(AtomicBool::new(false));
            let cancelled = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&cancelled));
            let child = spawn_into(me, outer, move |fiber| {
                assert!(start(fiber) > 0);
                generated(fiber);
                let scope = open_scope(fiber);
                enter_case(fiber);
                let case = case_ref(fiber).unwrap();
                let done = Arc::new(AtomicBool::new(false));
                let finished = Arc::clone(&done);
                detach(fiber, move |member| {
                    starts.store(true, Ordering::SeqCst);
                    while !told.load(Ordering::SeqCst) {
                        testing::yield_turn(member);
                    }
                    while !testing::entry_check(member) {
                        crate::sched::case_hooks::decide_here(member, "test::poll");
                    }
                    finished.store(true, Ordering::SeqCst);
                    0
                });
                while !testing::entry_check(fiber) {
                    testing::yield_turn(fiber);
                }
                yield_until(fiber, || done.load(Ordering::SeqCst));
                *kept.lock() = Some((done.load(Ordering::SeqCst), case.ending(), case.seen().mode));
                close_scope(fiber, scope);
                0
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            crate::fiber_ops::cancel::cancel(&outer_state);
            drop(outer_state);
            cancelled.store(true, Ordering::SeqCst);
            // The body returns: its own cancellation is no failure (D-671).
            assert!(close_scope(me, outer));
            release(child);
            1
        });
        let label = format!("{threads} workers, stress {stress}");
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(
            seen.lock().take(),
            Some((true, None, CaseMode::Draining)),
            "{label}"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2058, D-2050, GT's review finding 1: a cancellation from outside a
/// case stops a detached member that loops with no decision point, never
/// passing its turn: the walk that marks the case's scope also cancels the
/// bases of the case's detached fibers, so the member's next entry check
/// sees the cancellation, it ends, and the body's fiber acts again. Before
/// the cancellation the member passes its turn, so the case reaches no
/// limit. The case records no ending. At 2 and 8 workers, the second with
/// and without the migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn an_outside_cancellation_ends_a_detached_member_that_spins_with_no_decision() {
    for (threads, stress) in [(2, false), (8, false), (8, true)] {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let seen: Arc<Mutex<Option<Drained>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().unwrap();
            let started = Arc::new(AtomicBool::new(false));
            let cancelled = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&cancelled));
            let child = spawn_into(me, outer, move |fiber| {
                assert!(start(fiber) > 0);
                generated(fiber);
                let scope = open_scope(fiber);
                enter_case(fiber);
                let case = case_ref(fiber).unwrap();
                let done = Arc::new(AtomicBool::new(false));
                let finished = Arc::clone(&done);
                detach(fiber, move |member| {
                    starts.store(true, Ordering::SeqCst);
                    while !told.load(Ordering::SeqCst) {
                        testing::yield_turn(member);
                    }
                    // No decision point and no yield: only the cancellation
                    // of its base ends the loop.
                    while !testing::entry_check(member) {
                        std::hint::spin_loop();
                    }
                    finished.store(true, Ordering::SeqCst);
                    0
                });
                while !testing::entry_check(fiber) {
                    testing::yield_turn(fiber);
                }
                yield_until(fiber, || done.load(Ordering::SeqCst));
                *kept.lock() = Some((done.load(Ordering::SeqCst), case.ending(), case.seen().mode));
                close_scope(fiber, scope);
                0
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            crate::fiber_ops::cancel::cancel(&outer_state);
            drop(outer_state);
            cancelled.store(true, Ordering::SeqCst);
            assert!(close_scope(me, outer));
            release(child);
            1
        });
        let label = format!("{threads} workers, stress {stress}");
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(
            seen.lock().take(),
            Some((true, None, CaseMode::Draining)),
            "{label}"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// What [`a_detached_panic_while_a_case_drains_for_an_outside_cancellation_is_printed`]
/// reads of its case: its ending and its mode.
type Unrecorded = (Option<Ending>, CaseMode);

/// Whether `capture` holds a write that contains `text`.
fn printed(capture: &capture::Capture, text: &str) -> bool {
    capture.take().into_iter().any(|chunk| match chunk {
        capture::Chunk::Write(_, bytes) => String::from_utf8_lossy(&bytes).contains(text),
        capture::Chunk::Flush => false,
    })
}

/// D-2078, D-2058, D-669: a detached fiber that panics while its case
/// drains for a cancellation from outside, with no ending recorded, has its
/// panic printed as D-669 prints it outside a case, to the case's capture,
/// the test's for a run that keeps its output; the case keeps no ending and
/// the property ends cancelled. At 2 and 8 workers, the second with and
/// without the migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_while_a_case_drains_for_an_outside_cancellation_is_printed() {
    for (threads, stress) in [(2, false), (8, false), (8, true)] {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<Unrecorded>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().unwrap();
            let started = Arc::new(AtomicBool::new(false));
            let cancelled = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&cancelled));
            let child = spawn_into(me, outer, move |fiber| {
                assert!(start(fiber) > 0);
                generated(fiber);
                let scope = open_scope(fiber);
                enter_case(fiber);
                let case = case_ref(fiber).unwrap();
                detach(fiber, move |member| {
                    starts.store(true, Ordering::SeqCst);
                    while !told.load(Ordering::SeqCst) {
                        testing::yield_turn(member);
                    }
                    panic_on(member)
                });
                while !testing::entry_check(fiber) {
                    testing::yield_turn(fiber);
                }
                yield_until(fiber, || case.seen().members.len() == 1);
                *kept.lock() = Some((case.ending(), case.seen().mode));
                close_scope(fiber, scope);
                0
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            crate::fiber_ops::cancel::cancel(&outer_state);
            drop(outer_state);
            cancelled.store(true, Ordering::SeqCst);
            assert!(close_scope(me, outer));
            release(child);
            1
        });
        let label = format!("{threads} workers, stress {stress}");
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(
            seen.lock().take(),
            Some((None, CaseMode::Draining)),
            "{label}"
        );
        let (text, place) = DETACHED_FAILURE;
        assert!(
            printed(&capture, &format!("panicked at {place}:\n{text}")),
            "{label}: the detached panic was not printed"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2078, D-2058, D-2051: the body's fiber sees a cancellation from
/// outside its case and closes the case with no decision on the way, while
/// a detached member that has not seen it is held. The finish gives that
/// member the turn, and it panics: the finish read the scope's state before
/// it let the scope go, so the case drains for a cancellation from outside
/// with no ending, and the panic is printed as D-669 prints it outside a
/// case. At 2 and 8 workers, the second with and without the migration
/// stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_during_the_finish_after_an_outside_cancellation_is_printed() {
    for (threads, stress) in [(2, false), (8, false), (8, true)] {
        let runtime = testing::tuned(threads, stress, true);
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<Option<Ending>>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().unwrap();
            let spinning = Arc::new(AtomicBool::new(false));
            let spins = Arc::clone(&spinning);
            let child = spawn_into(me, outer, move |fiber| {
                assert!(start(fiber) > 0);
                generated(fiber);
                let scope = open_scope(fiber);
                enter_case(fiber);
                let case = case_ref(fiber).unwrap();
                let started = Arc::new(AtomicBool::new(false));
                let go = Arc::new(AtomicBool::new(false));
                let (starts, told) = (Arc::clone(&started), Arc::clone(&go));
                detach(fiber, move |member| {
                    starts.store(true, Ordering::SeqCst);
                    while !told.load(Ordering::SeqCst) {
                        testing::yield_turn(member);
                    }
                    panic_on(member)
                });
                yield_until(fiber, || started.load(Ordering::SeqCst));
                // The body keeps the turn, with no decision, until the
                // cancellation reaches it: the member stays held.
                spins.store(true, Ordering::SeqCst);
                while !testing::entry_check(fiber) {
                    std::hint::spin_loop();
                }
                go.store(true, Ordering::SeqCst);
                close_scope(fiber, scope);
                *kept.lock() = Some(case.ending());
                0
            });
            yield_until(me, || spinning.load(Ordering::SeqCst));
            crate::fiber_ops::cancel::cancel(&outer_state);
            drop(outer_state);
            assert!(close_scope(me, outer));
            release(child);
            1
        });
        let label = format!("{threads} workers, stress {stress}");
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(seen.lock().take(), Some(None), "{label}");
        let (text, place) = DETACHED_FAILURE;
        assert!(
            printed(&capture, &format!("panicked at {place}:\n{text}")),
            "{label}: the detached panic was not printed"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2084, D-2051, D-1962: a detached member that is held when the body of
/// a generated case returns, and that panics once the finish gives it the
/// turn, has its panic printed as D-669 prints it, to the test's capture,
/// which `cheby test` keeps, and not to the case's own, which a generated
/// case drops: the case writes into a capture of its own here, since the
/// run keeps no output. The panic is no ending: the case passed, and its
/// endings were judged before the finish. At 1, 2, 4 and 8 workers, the
/// last with and without the migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_in_the_finish_of_a_passing_case_reaches_the_tests_capture() {
    let counts = THREADS.into_iter().map(|threads| (threads, false));
    for (threads, stress) in counts.chain([(8, false), (8, true)]) {
        let runtime = testing::tuned(threads, stress, true);
        let label = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, false);
            let started = Arc::new(AtomicBool::new(false));
            let go = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&go));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                while !told.load(Ordering::SeqCst) {
                    testing::yield_turn(member);
                }
                panic_on(member)
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            // The body keeps the turn from here, with no decision, so the
            // member stays held until the finish gives it the turn.
            go.store(true, Ordering::SeqCst);
            let status = end_case(me);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(seen.lock().take(), Some((0, String::new())), "{label}");
        let (text, place) = DETACHED_FAILURE;
        assert!(
            printed(&capture, &format!("panicked at {place}:\n{text}")),
            "{label}: the detached panic did not reach the test's capture"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2084, D-2070, D-2049: a detached fiber that panics during the finish
/// of a case whose body panicked has its panic dropped: the body's panic is
/// the case's ending, so nothing reaches the test's capture. The member is
/// held, ready to panic, while the body panics and its scope closes, and
/// the finish gives it the turn. At 1, 2, 4 and 8 workers, the last with
/// and without the migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_in_the_finish_after_the_bodys_panic_is_dropped() {
    let counts = THREADS.into_iter().map(|threads| (threads, false));
    for (threads, stress) in counts.chain([(8, false), (8, true)]) {
        let runtime = testing::tuned(threads, stress, true);
        let label = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let panicked = Arc::new(AtomicBool::new(false));
        let raised = Arc::clone(&panicked);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, false);
            let scope = open_scope(me);
            enter_case(me);
            let started = Arc::new(AtomicBool::new(false));
            let go = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&go));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                while !told.load(Ordering::SeqCst) {
                    testing::yield_turn(member);
                }
                raised.store(true, Ordering::SeqCst);
                panic_on(member)
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            // The body keeps the turn from here, with no decision, so the
            // member stays held until the finish gives it the turn.
            go.store(true, Ordering::SeqCst);
            panic_with(me, "the body's", None);
            assert!(!close_scope(me, scope));
            let status = end_case(me);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert!(
            panicked.load(Ordering::SeqCst),
            "{label}: the member did not panic"
        );
        assert_eq!(seen.lock().take(), Some((0, String::new())), "{label}");
        assert!(
            !printed(&capture, "panicked"),
            "{label}: the detached panic reached the test's capture"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2090, D-2084: a detached fiber that panics during the finish of a case
/// whose body returned `Err` has its panic dropped: the report shows why the
/// case failed, and the print would come again with every shrink run. The
/// member is held, ready to panic, while the body returns, and the finish
/// gives it the turn. At 1, 2, 4 and 8 workers, the last with and without
/// the migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_in_the_finish_after_an_err_is_dropped() {
    let counts = THREADS.into_iter().map(|threads| (threads, false));
    for (threads, stress) in counts.chain([(8, false), (8, true)]) {
        let runtime = testing::tuned(threads, stress, true);
        let label = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let panicked = Arc::new(AtomicBool::new(false));
        let raised = Arc::clone(&panicked);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, false);
            let started = Arc::new(AtomicBool::new(false));
            let go = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&go));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                while !told.load(Ordering::SeqCst) {
                    testing::yield_turn(member);
                }
                raised.store(true, Ordering::SeqCst);
                panic_on(member)
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            // The body keeps the turn from here, with no decision, so the
            // member stays held until the finish gives it the turn. The
            // body returned `Err`, as `sys_case_end(True)` says.
            go.store(true, Ordering::SeqCst);
            let status = end_case_as(me, true);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert!(
            panicked.load(Ordering::SeqCst),
            "{label}: the member did not panic"
        );
        assert_eq!(seen.lock().take(), Some((0, String::new())), "{label}");
        assert!(
            !printed(&capture, "panicked"),
            "{label}: the detached panic reached the test's capture"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2090, D-2084, D-1812: a detached fiber that panics during the finish
/// of a skipped case has its panic printed to the test's capture, also when
/// the skip panicked through the body, as `assume(False)` does: a skipped
/// case shows no failure. The member is held, ready to panic, while the
/// body marks the case skipped and panics, and the finish gives it the
/// turn. At 1, 2, 4 and 8 workers, the last with and without the migration
/// stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_in_the_finish_of_a_skipped_case_reaches_the_tests_capture() {
    let counts = THREADS.into_iter().map(|threads| (threads, false));
    for (threads, stress) in counts.chain([(8, false), (8, true)]) {
        let runtime = testing::tuned(threads, stress, true);
        let label = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, false);
            let scope = open_scope(me);
            enter_case(me);
            let started = Arc::new(AtomicBool::new(false));
            let go = Arc::new(AtomicBool::new(false));
            let (starts, told) = (Arc::clone(&started), Arc::clone(&go));
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                while !told.load(Ordering::SeqCst) {
                    testing::yield_turn(member);
                }
                panic_on(member)
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            // The body keeps the turn from here, with no decision, so the
            // member stays held until the finish gives it the turn.
            go.store(true, Ordering::SeqCst);
            skip(me);
            panic_with(me, "`property::assume` skipped the case", None);
            assert!(!close_scope(me, scope));
            let status = end_case_as(me, true);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        assert_eq!(
            seen.lock().take(),
            Some((status::SKIPPED, String::new())),
            "{label}"
        );
        let (text, place) = DETACHED_FAILURE;
        assert!(
            printed(&capture, &format!("panicked at {place}:\n{text}")),
            "{label}: the detached panic did not reach the test's capture"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// D-2078, D-2049, D-2028: a detached fiber that panics after an earlier
/// ending of its case, another detached fiber's panic, has its panic
/// dropped: the case's ending stays the first panic, and neither is
/// printed. At 1, 2, 4 and 8 workers, the last with and without the
/// migration stress mode.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_panic_after_an_ending_is_dropped() {
    let counts = THREADS.into_iter().map(|threads| (threads, false));
    for (threads, stress) in counts.chain([(8, false), (8, true)]) {
        let runtime = testing::tuned(threads, stress, true);
        let label = format!("{threads} workers, stress {stress}");
        let domain = Domain::new();
        let capture = capture::Capture::new();
        let group = DetachedGroup::for_test(Some(Arc::clone(&capture)), None);
        let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            begin(me, Mode::Generate, Vec::new(), 0, false, true);
            let case = case_ref(me).unwrap();
            let watched = case.clone();
            detach(me, move |member| {
                yield_until(member, || watched.ending().is_some());
                second_panic_on(member)
            });
            detach(me, panic_on);
            yield_until(me, || case.seen().members.len() == 1);
            let status = end_case(me);
            *kept.lock() = Some((status, last_ending(me)));
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "{label}");
        let (text, place) = DETACHED_FAILURE;
        assert_eq!(
            seen.lock().take(),
            Some((status::ENDED, format!("panicked at {place}:\n{text}"))),
            "{label}"
        );
        assert!(!printed(&capture, "panicked"), "{label}");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "{label}");
    }
}

/// Raises an `Explicit` panic on `me` as generated code does, with a
/// message and place of its own, unlike [`panic_on`]'s; returns 0 with the
/// flag set.
fn second_panic_on(me: &ExecCtx) -> Word {
    let message = values::string("a later detached failure");
    let location = values::string("e.cheby:5:6");
    // SAFETY: the running fiber's context and live strings, borrowed.
    unsafe {
        crate::panic::cheby_rt_panic(ctx_of(me), PanicKind::Explicit.code(), message, location);
    }
    release(message);
    release(location);
    0
}

/// The drops of the external type `CaseHeld`, counted by its drop function.
static CASE_DROPS: AtomicUsize = AtomicUsize::new(0);

/// The drop function of the test's external type `CaseHeld`.
unsafe extern "C" fn count_case_drop(_: *mut std::ffi::c_void) {
    CASE_DROPS.fetch_add(1, Ordering::SeqCst);
}

/// The key of `CaseHeld`, registered once.
fn case_held_key() -> u64 {
    static KEY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *KEY.get_or_init(|| {
        let key = crate::layout::type_key("property_tests", "CaseHeld");
        crate::layout::register_external_with_drop("CaseHeld", key, Some(count_case_drop)).unwrap();
        key
    })
}

/// D-1839, D-2051, D-949: a detached member of a case holds a value of an
/// external type with a drop function. The finish cancels the member,
/// which releases the value, and the drop function runs once: the finish
/// is no teardown. While a host tears the test's group down, the case's
/// group reads the test's mark, and the drop function does not run.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_cases_detached_fiber_runs_drop_functions_unless_its_test_is_torn_down() {
    let key = case_held_key();
    for torn in [false, true] {
        let runtime = runtime(2);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let test = Arc::clone(&group);
        let before = CASE_DROPS.load(Ordering::SeqCst);
        let outcome = root_in(&runtime, &domain, &group, move |me| {
            assert!(start(me) > 0);
            generated(me);
            let started = Arc::new(AtomicBool::new(false));
            let starts = Arc::clone(&started);
            detach(me, move |member| {
                // SAFETY: the running fiber's context and the key of a
                // registered external type, whose handle is never read.
                let held = unsafe { crate::ffi::cheby_rt_ffi_external(ctx_of(member), 1, key) };
                starts.store(true, Ordering::SeqCst);
                let word = until_cancelled_in_a_case(member);
                release(held);
                word
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            test.set_tearing_down(torn);
            end_case(me);
            test.set_tearing_down(false);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "torn {torn}");
        let ran = CASE_DROPS.load(Ordering::SeqCst).saturating_sub(before);
        assert_eq!(ran, usize::from(!torn), "torn {torn}");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "torn {torn}");
    }
}

// ---------------------------------------------------------------------
// The kernels of machines (D-2196, D-2198, D-2199, D-2203)

/// `sys_case_tick` on `me`.
fn tick_of(me: &ExecCtx) -> i64 {
    // SAFETY: the running fiber's context.
    unsafe { super::cheby_property_sys_case_tick(ctx_of(me)) }
}

/// `sys_case_fiber` on `me`.
fn fiber_of(me: &ExecCtx) -> i64 {
    // SAFETY: the running fiber's context.
    unsafe { super::cheby_property_sys_case_fiber(ctx_of(me)) }
}

/// `sys_case_name_scope` on `me` with `path`, line 4, column 3.
fn name_scope_at(me: &ExecCtx, path: &str) {
    let path = values::string(path);
    // SAFETY: the running fiber's context and a live `String`, borrowed.
    unsafe { super::cheby_property_sys_case_name_scope(ctx_of(me), path, 4, 3) };
    release(path);
}

/// D-2203, D-2196, D-2092: on an isolated entry, as on the thread backend,
/// the count of a case starts at 1 in each case and the body's fiber is
/// fiber 1; the name kernel, outside every scope, names nothing and raises
/// nothing, in a case that renders nothing and in one that renders.
#[test]
fn the_machine_kernels_work_on_an_isolated_entry() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        assert_eq!((tick_of(me), tick_of(me), fiber_of(me)), (1, 2, 1));
        name_scope_at(me, "a.cheby");
        assert!(crate::sched::case_hooks::scope_name(me).is_none());
        end_case(me);
        begin(me, Mode::Generate, Vec::new(), 0, true, true);
        assert_eq!(tick_of(me), 1, "a new case counts from 1");
        name_scope_at(me, "a.cheby");
        assert!(crate::sched::case_hooks::scope_name(me).is_none());
        end_case(me);
        end(me);
    });
}

/// D-2203, D-2196: the count of a case goes up by one at each reading on
/// any of its fibers and starts at 1 in the next case; the body's fiber is
/// fiber 1, and a fiber it spawns gets the next number, as the world lines
/// number it. At one, two and four workers.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_count_of_a_case_is_shared_and_fibers_have_their_numbers() {
    for threads in THREADS {
        let runtime = runtime(threads);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let outcome = root_in(&runtime, &domain, &group, |me| {
            assert!(start(me) > 0);
            generated(me);
            assert_eq!((tick_of(me), fiber_of(me)), (1, 1));
            let seen = on_a_spawned_fiber(me, |member| (tick_of(member), fiber_of(member)));
            assert_eq!(seen, (2, 2));
            let seen = on_a_spawned_fiber(me, |member| (tick_of(member), fiber_of(member)));
            assert_eq!(seen, (3, 3));
            assert_eq!((tick_of(me), fiber_of(me)), (4, 1));
            end_case(me);
            generated(me);
            assert_eq!(tick_of(me), 1, "the next case counts from 1");
            end_case(me);
            end(me);
            1
        });
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// The backtrace of a panic on a list's fiber, as its fiber's walk gives
/// it, and as the case keeps it, without the runner's outer frames
/// (D-2053, D-2199).
const LIST_PANIC: (&str, &str) = (
    "backtrace:\n  in demo::perform at a.cheby:9:5\n  in std::property::run_parallel_at::{fn#2}\n  \
     in std::fiber::run\n",
    "backtrace:\n  in demo::perform at a.cheby:9:5\n",
);

/// The backtrace of the raise with which the body passes a panic on, with
/// the frames of the body under it, and as the case keeps it, without the
/// frame of `run_parallel` (D-2208).
const RAISE: (&str, &str) = (
    "backtrace:\n  in std::fiber::raise\n  in std::property::run_parallel_at\n  \
     in demo::body at a.cheby:4:3\n  in std::fiber::scope\n  in std::property::run_body\n",
    "backtrace:\n  in std::fiber::raise\n  in demo::body at a.cheby:4:3\n",
);

/// Starts a panic on the fiber with `message` at `location` and
/// `backtrace`, as a raise does, and sets the flag, as [`panic_with`]
/// does.
fn panic_at(me: &ExecCtx, message: &str, location: &str, backtrace: &str) {
    let report = PanicReport::new(PanicKind::Explicit, Some(message), location)
        .with_backtrace(Some(Box::from(backtrace)));
    start_panic(me, report);
    crate::unwind::guard::set_flag(me);
}

/// Closes `scope`, which a panic failed, and takes the message and
/// location of its first cause, as `fiber::scope` gives them for
/// `fiber::raise` to raise again.
fn close_failed(me: &ExecCtx, scope: Word) -> (String, String) {
    assert!(!close_scope(me, scope), "the scope failed");
    let failure = me
        .conc
        .take_last_failure()
        .expect("the scope recorded why it failed");
    (failure.message, failure.location)
}

/// Spawns into `scope` a fiber that runs `body`, and yields until `body`
/// has returned; returns the fiber's `Fiber` handle, owned.
fn run_member(me: &ExecCtx, scope: Word, body: impl FnOnce(&ExecCtx) + Send + 'static) -> Word {
    let done = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&done);
    let fiber = spawn_into(me, scope, move |member| {
        body(member);
        seen.store(true, Ordering::SeqCst);
        values::nil()
    });
    yield_until(me, || done.load(Ordering::SeqCst));
    fiber
}

/// Runs `body` in a generated case of a new property on a root of one
/// worker, inside a scope of the body that catches what `body` leaves
/// unwinding; `render` says whether the case renders its draws.
fn in_a_rendered_case(render: bool, body: impl FnOnce(&ExecCtx) + Send + 'static) {
    let runtime = runtime(1);
    let domain = Domain::new();
    let group = DetachedGroup::new();
    let outcome = root_in(&runtime, &domain, &group, move |me| {
        assert!(start(me) > 0);
        begin(me, Mode::Generate, Vec::new(), 0, render, true);
        let caught = open_scope(me);
        body(me);
        if close_scope(me, caught) {
            assert!(me.conc.take_last_failure().is_none());
        } else {
            assert!(me.conc.take_last_failure().is_some());
        }
        end_case(me);
        end(me);
        1
    });
    assert_eq!(outcome, EntryOutcome::Returned(1));
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
}

/// D-2199, D-2053, D-1097: a list's panic fails the scope that
/// `run_parallel` named, `fiber::scope` gives it once the scope has
/// closed, and `fiber::raise` raises it again on the body's fiber: that
/// raise keeps the list's backtrace, cut as a member's, in place of its
/// own. The scope is named, and the rule holds, in a case that renders
/// nothing too.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_lists_backtrace_stands_in_for_the_raise_that_passes_it_on() {
    for render in [true, false] {
        in_a_rendered_case(render, move |me| {
            let lists = open_scope(me);
            name_scope_at(me, "a.cheby");
            assert!(
                crate::sched::case_hooks::scope_name(me).is_some_and(|name| name.opener_only),
                "render {render}"
            );
            release(run_member(me, lists, |list| {
                panic_at(list, "boom", "a.cheby:9:5", LIST_PANIC.0);
            }));
            let (message, location) = close_failed(me, lists);
            assert_eq!(
                (message.as_str(), location.as_str()),
                ("boom", "a.cheby:9:5")
            );
            assert_eq!(case_backtrace(me), None, "a list's panic is not the case's");
            panic_at(me, &message, &location, RAISE.0);
            assert_eq!(
                case_backtrace(me).as_deref(),
                Some(LIST_PANIC.1),
                "render {render}"
            );
        });
    }
}

/// D-2199: only a raise of a panic with the list's message and location
/// takes the list's backtrace; a raise of another panic, and a panic of the
/// body that is no raise, keep their own.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn only_a_raise_of_the_lists_panic_takes_its_backtrace() {
    in_a_rendered_case(true, |me| {
        let lists = open_scope(me);
        name_scope_at(me, "a.cheby");
        release(run_member(me, lists, |list| {
            panic_at(list, "boom", "a.cheby:9:5", LIST_PANIC.0);
        }));
        let _ = close_failed(me, lists);
        let own = "backtrace:\n  in demo::body at a.cheby:4:3\n";
        let panics = [
            ("other", "a.cheby:9:5", RAISE.0, RAISE.1),
            ("boom", "a.cheby:9:6", RAISE.0, RAISE.1),
            ("boom", "a.cheby:9:5", own, own),
            ("boom", "a.cheby:9:5", RAISE.0, LIST_PANIC.1),
        ];
        for (message, location, backtrace, kept) in panics {
            let scope = open_scope(me);
            panic_at(me, message, location, backtrace);
            let _ = close_failed(me, scope);
            assert_eq!(
                case_backtrace(me).as_deref(),
                Some(kept),
                "{message} at {location}"
            );
        }
    });
}

/// D-2199: a list's fiber that catches a panic of its own in a scope of its
/// own and goes on, then another list's panic with the same message and
/// location, which fails the named scope: the raise takes the later
/// backtrace, that of the panic passed on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_caught_panic_of_a_list_stands_in_for_nothing() {
    in_a_rendered_case(true, |me| {
        let lists = open_scope(me);
        name_scope_at(me, "a.cheby");
        let first = run_member(me, lists, |list| {
            let own = open_scope(list);
            panic_at(
                list,
                "boom",
                "a.cheby:9:5",
                "backtrace:\n  in demo::caught at a.cheby:8:1\n",
            );
            let _ = close_failed(list, own);
        });
        let second = run_member(me, lists, |list| {
            panic_at(list, "boom", "a.cheby:9:5", LIST_PANIC.0);
        });
        release(first);
        release(second);
        let (message, location) = close_failed(me, lists);
        panic_at(me, &message, &location, RAISE.0);
        assert_eq!(case_backtrace(me).as_deref(), Some(LIST_PANIC.1));
    });
}

/// D-2199, D-666: two lists panic, the one spawned second first; the
/// scope's first cause is that one, so the raise that passes it on takes
/// its backtrace, not that of the later panic of the list spawned first.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn the_raise_takes_the_backtrace_of_the_panic_it_passes_on() {
    in_a_rendered_case(true, |me| {
        let lists = open_scope(me);
        name_scope_at(me, "a.cheby");
        let gate = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&gate);
        let done = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&done);
        let first = spawn_into(me, lists, move |list| {
            yield_until(list, || open.load(Ordering::SeqCst));
            panic_at(
                list,
                "later",
                "a.cheby:5:1",
                "backtrace:\n  in demo::later at a.cheby:5:1\n",
            );
            seen.store(true, Ordering::SeqCst);
            values::nil()
        });
        let second = run_member(me, lists, |list| {
            panic_at(list, "boom", "a.cheby:9:5", LIST_PANIC.0);
        });
        gate.store(true, Ordering::SeqCst);
        yield_until(me, || done.load(Ordering::SeqCst));
        release(first);
        release(second);
        let (message, location) = close_failed(me, lists);
        assert_eq!(message, "boom", "the first panic by start is the scope's");
        panic_at(me, &message, &location, RAISE.0);
        assert_eq!(case_backtrace(me).as_deref(), Some(LIST_PANIC.1));
    });
}

/// D-2199, D-2204 (plan review, finding 12): `run_parallel` called on a
/// list's fiber, inside `perform`: the inner list's backtrace stands in for
/// the raise of that fiber, the inner scope's opener, which is kept in turn
/// as that list's, and so for the raise of the body, the outer opener.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_nested_lists_backtrace_reaches_the_outer_opener() {
    in_a_rendered_case(true, |me| {
        let outer = open_scope(me);
        name_scope_at(me, "a.cheby");
        let opener = run_member(me, outer, |list| {
            let inner = open_scope(list);
            name_scope_at(list, "b.cheby");
            release(run_member(list, inner, |deep| {
                panic_at(deep, "deep", "b.cheby:9:5", LIST_PANIC.0);
            }));
            let (message, location) = close_failed(list, inner);
            panic_at(
                list,
                &message,
                &location,
                "backtrace:\n  in std::fiber::raise\n  in std::property::run_parallel_at\n  \
                 in std::fiber::run\n",
            );
        });
        release(opener);
        let (message, location) = close_failed(me, outer);
        assert_eq!(message, "deep");
        assert_eq!(case_backtrace(me), None);
        panic_at(me, &message, &location, RAISE.0);
        assert_eq!(case_backtrace(me).as_deref(), Some(LIST_PANIC.1));
    });
}

/// D-2053 unchanged: a member's panic in a scope that `run_parallel` did
/// not name stands in for nothing: the body's raise of it keeps its own
/// backtrace, in a case that renders and in one that does not.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_members_backtrace_outside_a_named_scope_stands_in_for_nothing() {
    for render in [true, false] {
        in_a_rendered_case(render, move |me| {
            let scope = open_scope(me);
            release(run_member(me, scope, |member| {
                panic_at(member, "boom", "a.cheby:9:5", LIST_PANIC.0);
            }));
            let (message, location) = close_failed(me, scope);
            panic_at(me, &message, &location, RAISE.0);
            assert_eq!(
                case_backtrace(me).as_deref(),
                Some(RAISE.1),
                "render {render}"
            );
        });
    }
}

/// D-2206, D-1963: the first read of a machine's step, a draw that the note
/// [`STEP_NOTE`] marks, reads a stop past the end of a strict replay's record,
/// with no mark, and the sink appends it. Within the record it reads the
/// record; a later read of the step, a read of a lenient replay, and a read
/// after the step's draw ended are overruns past the end, as before.
#[test]
fn a_machines_step_reads_a_stop_past_the_end_of_a_strict_record() {
    on_entry(|me| {
        assert!(start(me) > 0);
        begin(me, Mode::Strict, vec![1, 4], 0, false, true);
        assert_eq!(draw_begin(me), 2);
        assert!(note(me, STEP_NOTE));
        assert_eq!(read(me, 1), 1, "within the record");
        assert!(note(me, 1));
        assert_eq!(read(me, 9), 4);
        assert!(note(me, 4));
        draw_end(me, String::new(), String::new());
        assert_eq!(draw_begin(me), 2);
        assert!(note(me, STEP_NOTE));
        assert_eq!(read(me, 1), 0, "a stop");
        assert!(note(me, 0));
        draw_end(me, String::new(), String::new());
        assert_eq!(end_case(me), 0, "no overrun, nothing unread");
        assert_eq!(last_record(me), [1, 4, 0]);
        // The step's second read past the end is an overrun.
        begin(me, Mode::Strict, vec![1], 0, false, true);
        assert_eq!(draw_begin(me), 2);
        assert!(note(me, STEP_NOTE));
        assert_eq!(read(me, 1), 1);
        assert!(note(me, 1));
        assert_eq!(read(me, 9), -1, "a command past the end");
        draw_end(me, String::new(), String::new());
        assert_eq!(end_case(me), status::OVERRUN);
        // The mark ends with its draw.
        begin(me, Mode::Strict, Vec::new(), 0, false, true);
        assert_eq!(draw_begin(me), 2);
        assert!(note(me, STEP_NOTE));
        draw_end(me, String::new(), String::new());
        assert_eq!(draw_begin(me), 2);
        assert_eq!(read(me, 1), -1, "a draw that is no step");
        draw_end(me, String::new(), String::new());
        assert_eq!(end_case(me), status::OVERRUN);
        // A lenient replay, as the shrinker's, reads past the end as before.
        begin(me, Mode::Lenient, Vec::new(), 0, false, true);
        assert_eq!(draw_begin(me), 2);
        assert!(note(me, STEP_NOTE));
        assert_eq!(read(me, 1), -1, "lenient");
        draw_end(me, String::new(), String::new());
        assert_eq!(end_case(me), status::OVERRUN);
        end(me);
    });
}

/// D-2205: a span opens and closes outside a draw, as a machine's step opens
/// one around its draw and `perform`, and a draw inside it, as one of
/// `perform`, is no draw inside a generator (D-2054): its own span nests.
#[test]
fn a_steps_span_holds_the_draws_inside_it() {
    on_entry(|me| {
        assert!(start(me) > 0);
        generated(me);
        assert!(note(me, -1), "the step's span");
        assert_eq!(draw_begin(me), 0);
        assert!(note(me, -1));
        assert!(note(me, 1));
        assert!(note(me, 7));
        assert!(note(me, -2));
        draw_end(me, String::new(), String::new());
        assert!(!drawing(me));
        assert_eq!(draw_begin(me), 0, "perform's draw");
        assert!(note(me, -1));
        assert!(note(me, 3));
        assert!(note(me, -2));
        draw_end(me, String::new(), String::new());
        assert!(note(me, -2), "the step's span closes");
        assert_eq!(end_case(me), 0);
        assert_eq!(last_spans(me), [(0, 2), (2, 3), (0, 3)]);
        end(me);
    });
}

/// D-2208, D-2211: the frames of a machine of `std::property` between the
/// frames of `perform` or `expect` and those of the code that called the
/// machine go from a kept backtrace, with their fold lines, from the body's, a
/// detached member's and a list's, also while `run_parallel` draws its lists
/// and searches for an order; other frames of `std::property`, such as a
/// draw's inside `perform`, stay.
#[test]
fn a_machines_frames_go_from_kept_backtraces() {
    let perform = "  in demo::fails at a.cheby:3:3\n  in demo::main::{fn#1} at a.cheby:9:9\n";
    let machine = "  in std::property::performed\n  in std::property::commands_run::{fn#0}\n  \
                   in std::property::acted\n  in std::property::steps_after\n  \
                   in std::property::steps_after\n  (repeated 3 more times)\n  \
                   in std::property::commands_run\n  in std::property::run_sequential_at\n";
    let caller = "  in demo::main::{fn#0} at a.cheby:8:3\n";
    let runner = "  in std::property::check_at::{fn#0}\n  in std::fiber::scope\n  \
                  in std::property::run_body\n  in demo::main at a.cheby:7:3\n";
    assert_eq!(
        cut_at_case_scope(&format!("backtrace:\n{perform}{machine}{caller}{runner}")).as_deref(),
        Some(&*format!("backtrace:\n{perform}{caller}"))
    );
    // `perform` called a kernel in tail position: the caller's frame stays.
    assert_eq!(
        cut_at_case_scope(&format!("backtrace:\n{machine}{caller}{runner}")).as_deref(),
        Some(&*format!("backtrace:\n{caller}"))
    );
    // A draw inside `perform` keeps its frames, and `run_parallel`'s prefix
    // goes as `run_sequential`'s does.
    let drawn = "  in demo::halve at a.cheby:2:2\n  in std::gen::draw_with\n  \
                 in std::property::drawn_by\n  in std::property::draw_at\n";
    let prefix = "  in std::property::performed\n  in std::property::commands_run::{fn#0}\n  \
                  in std::property::acted\n  in std::property::steps_drawn\n  \
                  in std::property::commands_run\n  in std::property::run_parallel_at\n";
    assert_eq!(
        cut_at_case_scope(&format!(
            "backtrace:\n{drawn}{perform}{prefix}{caller}{runner}"
        ))
        .as_deref(),
        Some(&*format!("backtrace:\n{drawn}{perform}{caller}"))
    );
    // A detached member that ran `run_sequential`.
    let outside = "  <called from outside Cheby code>\n";
    let spawned =
        "  in demo::main::{fn#2} at a.cheby:12:5\n  in std::fiber::spawn_detached::{fn#0}\n";
    assert_eq!(
        &*cut_outer_runner_frames(&format!("backtrace:\n{perform}{machine}{spawned}{outside}")),
        format!("backtrace:\n{perform}  in demo::main::{{fn#2}} at a.cheby:12:5\n{outside}")
    );
    // D-2211: `expect` panics while `run_parallel` draws its lists, on the
    // calling fiber, and while it searches for an order. The walks are those
    // of std/property.cheby: `lists_drawn`'s own call and `linearizable`'s
    // are tail calls, so each leaves no frame of its own.
    let expect = "  in demo::model::{fn#1} at a.cheby:5:7\n";
    let drawing = "  in std::property::list_drawn::{fn#0}\n  in std::property::acted\n  \
                   in std::property::steps_after\n  in std::property::list_drawn\n  \
                   in std::property::lists_drawn\n  in std::property::after_prefix\n";
    assert_eq!(
        cut_at_case_scope(&format!("backtrace:\n{expect}{drawing}{caller}{runner}")).as_deref(),
        Some(&*format!("backtrace:\n{expect}{caller}"))
    );
    let search = "  in std::property::goes_next\n  in std::property::next_of\n  \
                  in std::property::next_of\n  in std::property::next_of\n  \
                  (repeated 1 more time)\n  in std::property::after_prefix\n";
    assert_eq!(
        cut_at_case_scope(&format!("backtrace:\n{expect}{search}{caller}{runner}")).as_deref(),
        Some(&*format!("backtrace:\n{expect}{caller}"))
    );
    // `run_parallel` in the body's tail position: no frame is left (D-2020).
    assert_eq!(
        cut_at_case_scope(&format!("backtrace:\n{search}{runner}")).as_deref(),
        Some(&*format!("backtrace:\n{TAIL_CALLED}\n"))
    );
    assert_eq!(
        &*cut_outer_runner_frames(&format!("backtrace:\n{expect}{drawing}{spawned}{outside}")),
        format!("backtrace:\n{expect}  in demo::main::{{fn#2}} at a.cheby:12:5\n{outside}")
    );
    // D-2211: the comparison's panic is raised in runtime code, so its
    // backtrace has no frame to cut and stays as it is, under both machines.
    let runtime = "backtrace:\n  <no frames: the panic was raised in runtime code>\n";
    assert_eq!(cut_at_case_scope(runtime), None);
    assert_eq!(&*cut_outer_runner_frames(runtime), runtime);
    // A list's fiber: the runner's outer frames go, a machine inside its
    // `perform` goes from between.
    let list = "  in std::property::list_ran\n  in std::property::list_run\n  \
                in std::property::after_prefix::{fn#1}::{fn#0}\n  in std::fiber::run\n";
    assert_eq!(
        &*cut_list_frames(&format!("backtrace:\n{perform}{list}{outside}")),
        format!("backtrace:\n{perform}{outside}")
    );
    assert_eq!(
        &*cut_list_frames(&format!(
            "backtrace:\n{perform}{machine}{perform}{list}{outside}"
        )),
        format!("backtrace:\n{perform}{perform}{outside}")
    );
}

/// D-2208: a list's fiber whose `perform` called a kernel that panicked in
/// tail position has no frame left: its backtrace is the heading and the line
/// that says tail calls replaced `perform`'s frames. D-2213: a frame of the
/// runner that is not `std::property`'s, such as the raise in `perform`'s
/// tail position of a panic caught from a fiber that `perform` spawned, stays
/// innermost, with the walk's last line.
/// A detached member keeps such a walk whole (D-2053).
#[test]
fn a_lists_backtrace_without_frames_says_why() {
    let outside = "  <called from outside Cheby code>\n";
    let list = "  in std::property::list_ran\n  in std::property::list_run\n  \
                in std::property::after_prefix::{fn#1}::{fn#0}\n  in std::fiber::run\n";
    let bare = format!("backtrace:\n{PERFORM_TAIL_CALLED}\n");
    assert_eq!(
        bare,
        "backtrace:\n  <no frames: tail calls replaced perform's frames>\n"
    );
    assert_eq!(
        &*cut_list_frames(&format!("backtrace:\n{list}{outside}")),
        bare
    );
    assert_eq!(&*cut_list_frames(&format!("backtrace:\n{list}")), bare);
    let raise = "  in std::fiber::raise\n";
    assert_eq!(
        &*cut_list_frames(&format!("backtrace:\n{raise}{list}{outside}")),
        format!("backtrace:\n{raise}{outside}")
    );
    let whole = format!("backtrace:\n{list}{outside}");
    assert_eq!(&*cut_outer_runner_frames(&whole), whole);
    for kept in [
        "backtrace:\n  <no frames: the panic was raised in runtime code>\n".to_owned(),
        format!("backtrace:\n{list}  (12 more frames)\n  (more frames not walked)\n"),
    ] {
        assert_eq!(&*cut_list_frames(&kept), kept);
    }
}

/// D-2208: every name of [`MACHINE_FUNCTIONS`] is a function of
/// `std/property.cheby`, so a rename there fails here rather than showing a
/// machine's frames.
#[test]
fn the_machines_functions_are_functions_of_std() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std/property.cheby");
    let source = std::fs::read_to_string(path).unwrap();
    for name in super::MACHINE_FUNCTIONS {
        assert!(
            source
                .lines()
                .any(|line| line.starts_with(&format!("fn {name}<"))
                    || line.starts_with(&format!("fn {name}("))),
            "`{name}` is no function of std/property.cheby"
        );
    }
}

/// D-2210, D-2209: the backtrace of a detached fiber's panic that ends the
/// case, as `case::detached_panicked` asks for it: a raise of a list's panic
/// takes the list's backtrace, as the body's raise does; another panic is cut
/// as a member's.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn a_detached_raise_of_a_lists_panic_takes_its_backtrace() {
    in_a_rendered_case(true, |me| {
        let lists = open_scope(me);
        name_scope_at(me, "a.cheby");
        release(run_member(me, lists, |list| {
            panic_at(list, "boom", "a.cheby:9:5", LIST_PANIC.0);
        }));
        let _ = close_failed(me, lists);
        assert_eq!(
            &*detached_backtrace(me, RAISE.0, "boom", "a.cheby:9:5"),
            LIST_PANIC.1
        );
        let detached = "backtrace:\n  in std::fiber::raise\n  in demo::main::{fn#1} at a.cheby:4:3\n  \
                        in std::fiber::spawn_detached::{fn#0}\n  <called from outside Cheby code>\n";
        assert_eq!(
            &*detached_backtrace(me, detached, "boom", "a.cheby:9:5"),
            LIST_PANIC.1,
            "any raise of that panic"
        );
        assert_eq!(
            &*detached_backtrace(me, detached, "other", "a.cheby:9:5"),
            &*cut_outer_runner_frames(detached)
        );
        let own = "backtrace:\n  in demo::small at a.cheby:2:10\n  \
                   in std::fiber::spawn_detached::{fn#0}\n  <called from outside Cheby code>\n";
        assert_eq!(
            &*detached_backtrace(me, own, "boom", "a.cheby:9:5"),
            "backtrace:\n  in demo::small at a.cheby:2:10\n  <called from outside Cheby code>\n",
            "no raise"
        );
    });
}
