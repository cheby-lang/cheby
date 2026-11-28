//! The runtime side of property tests (D-1986): the case object that
//! `std::property`'s private kernels read and write, the counter that
//! numbers a group's properties, and the session record that `cheby test`
//! hands a test (D-1830, D-1964).
//!
//! **The run.** A property that starts gets a [`PropertyRun`] on the
//! running fiber's control block ([`PropertySlot`]), numbered from 1 on
//! the fiber's group, or on an isolated entry's own counter when it has no
//! group (D-1964). Only one property runs per group at a time: a start on
//! a fiber that holds a run, or while the group's running flag is set, is
//! refused and not counted (D-1813). A run ends in one of four places:
//! `sys_property_end` when it passed ([`end`]), `sys_fail` when it
//! failed ([`fail_report`], which takes the last case's backtrace first,
//! D-1979), a scope's close that a cancellation or an unwinding passes
//! through ([`restore_at_close`]), and the base frame of a fiber that ends
//! while it holds one ([`release`]).
//!
//! **The case.** Rust data only, never a Cheby value (I-A, D-1594), so a
//! cancellation that skips the end of a case leaves nothing to release
//! (D-1986). It holds its mode ([`Mode`], D-1963), the replay prefix that
//! [`begin`] copies in and [`read`] reads by index, the drawn record and
//! its spans, which the sink ([`note`]) appends, so the record's length is
//! the cursor, the fresh-stream state, the draw lines, the labels, the
//! skip and overrun marks, the outer hash seed (D-1815), the case's own
//! capture (D-1962) and the backtrace of its last panic (D-1979). The world
//! sequence of D-1804 is there, always empty until wave 2. [`end_case`]
//! moves what the accessors read into the run's last case.
//!
//! **Hooks.** A fiber that holds no run pays one load at each hook:
//! `capture::current` ([`case_capture`]), a scope's open and close
//! ([`scope_word`], [`restore_at_close`]), `context::enter`
//! ([`derives_stream`]), `record::start_panic` when the panic carries a
//! backtrace ([`keeps_backtrace`], before it copies the backtrace) and the
//! base frames ([`release`]).
//!
//! **Interim panics** (D-1969, D-1970, D-1847). Until wave 2 controls a
//! case's world, a case that spawns a fiber, arms a timer or opens a socket
//! panics ([`uncontrolled`], [`Uncontrolled`]): the spawn kernels, the
//! sleep, a timed scope's open, a select with a pending timer arm, and
//! `net`'s listen and connects call it before they reserve, allocate, lock
//! or arm anything, at one load when the fiber holds no run.
//!
//! # Locks
//!
//! The slot's lock and the run's lock are leaves: never held across a
//! switch, never while the capture's, the group's or the session's lock is
//! taken (I-5), and the session's lock is a leaf too. A kernel that
//! allocates Cheby values takes its data out first and allocates after.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::abi::{PanicKind, Word};
use crate::capture::Capture;
use crate::ctx::ExecCtx;
use crate::fiber_ops::running;
use crate::panic::{PanicReport, fatal};
use crate::unwind::guard::guarded;
use crate::unwind::raise::{raise_panic, raise_prepared_from_runtime};
use crate::{list, string, values};

/// The most choices a case may make (D-1805): the sink refuses the next
/// one, and the case is skipped as too large.
pub(crate) const MAX_CHOICES: usize = 10_000;

/// The bits [`end_case`] returns.
pub(crate) mod status {
    /// The case is skipped: `assume(False)`, a rejected draw or a
    /// too-large one (D-1805, D-1812).
    pub(crate) const SKIPPED: i64 = 1;
    /// A replay read past its prefix, or, in strict mode, a choice above
    /// its bound (D-1963). Only the replay modes set it.
    pub(crate) const OVERRUN: i64 = 2;
    /// The case passed [`super::MAX_CHOICES`] (D-1805).
    pub(crate) const TOO_LARGE: i64 = 4;
    /// A strict replay left choices of its prefix unread (D-1963).
    pub(crate) const UNREAD: i64 = 8;
    /// The case spawned a fiber, and so raised the interim panic of
    /// [`super::Uncontrolled::Fiber`] (D-1969, D-1997).
    pub(crate) const SPAWNED: i64 = 16;
    /// The case armed a timer ([`super::Uncontrolled::Timer`]).
    pub(crate) const ARMED: i64 = 32;
    /// The case opened a socket ([`super::Uncontrolled::Socket`]).
    pub(crate) const OPENED: i64 = 64;
}

/// How a case reads its choices (D-1963).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// A generated case: its choices come from a fresh stream, never from
    /// a prefix.
    Generate,
    /// A shrink candidate: a choice above its bound is read as the bound,
    /// a read past the prefix is an overrun, and choices left unread are
    /// dropped.
    Lenient,
    /// A token, an entry of the failure file or the confirming run: a
    /// choice above its bound, a read past the prefix and choices left
    /// unread all mean that the record cannot be followed.
    Strict,
}

impl Mode {
    /// The mode of `sys_case_begin`'s code: 0 generate, 1 lenient, 2
    /// strict.
    pub(crate) const fn from_code(code: i64) -> Option<Self> {
        match code {
            0 => Some(Self::Generate),
            1 => Some(Self::Lenient),
            2 => Some(Self::Strict),
            _ => None,
        }
    }

    /// Whether the case replays a prefix.
    const fn replays(self) -> bool {
        match self {
            Self::Generate => false,
            Self::Lenient | Self::Strict => true,
        }
    }
}

// ---------------------------------------------------------------------
// The session record (D-1830)

/// What the session decided about one entry of the failure file (D-1829,
/// D-1974, D-1989).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The entry's replay followed its record and passed.
    Passed,
    /// The entry's replay failed.
    Failed,
    /// The entry's record could not be followed, or its case was skipped
    /// (D-1963, D-1994): the entry is stale.
    Unfollowable,
}

/// One entry of the failure file that the driver hands a test's session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    /// The entry's place in the parsed file.
    pub index: usize,
    /// The number of the property it belongs to (D-1807).
    pub property: i64,
    /// Its replay token (D-1827).
    pub token: String,
}

/// What `cheby test` gives a test's session (D-1830).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionInit {
    /// The run's seed (D-1807).
    pub seed: i64,
    /// The default number of cases (D-1809).
    pub cases: i64,
    /// The test's full name, D-541's `module "name"`.
    pub name: String,
    /// The test's entries of the failure file, of this target only.
    pub entries: Vec<SessionEntry>,
}

/// A new entry, or one that replaces an entry, that a failing property
/// recorded (D-1973).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// The number of the property.
    pub property: i64,
    /// The replay token of the reported case.
    pub token: String,
    /// The debug text of the values the reported run drew, one per
    /// rendered draw (D-1974).
    pub draws: Vec<String>,
    /// The index of the entry it replaces, or `None` for a new one.
    pub replaces: Option<usize>,
}

/// What a test's session gives back after the test (D-1830).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionResults {
    /// The number of properties that started (D-1964).
    pub started: i64,
    /// The verdicts on entries: the entry's index, the verdict and the
    /// debug text of the values its replay drew, one per rendered draw
    /// (D-1974), in the order they were given.
    pub verdicts: Vec<(usize, Verdict, Vec<String>)>,
    /// The new and replacing entries, in the order they were recorded.
    pub recorded: Vec<Recorded>,
}

/// The session record of one test (D-1830): what the host gives, read by
/// `std::property`'s kernels, and what they give back, which the host takes
/// after the test. Rust data only; its lock is a leaf.
#[derive(Debug)]
pub struct Session {
    /// The run's seed.
    seed: i64,
    /// The default number of cases.
    cases: i64,
    /// The test's full name.
    name: String,
    /// The test's entries of the failure file.
    entries: Vec<SessionEntry>,
    /// What the test gave back so far. A leaf lock.
    results: Mutex<SessionResults>,
}

impl Session {
    /// A session with `init`'s seed, case count, name and entries, and
    /// nothing given back yet.
    #[must_use]
    pub fn new(init: SessionInit) -> Self {
        Self {
            seed: init.seed,
            cases: init.cases,
            name: init.name,
            entries: init.entries,
            results: Mutex::new(SessionResults::default()),
        }
    }

    /// Takes what the test gave back: the properties started, the verdicts
    /// and the recorded entries. The host calls it after the test's
    /// teardown; a second call finds them empty.
    #[must_use]
    pub fn take(&self) -> SessionResults {
        std::mem::take(&mut *self.results.lock())
    }

    /// The run's seed.
    pub(crate) const fn seed(&self) -> i64 {
        self.seed
    }

    /// The default number of cases.
    pub(crate) const fn cases(&self) -> i64 {
        self.cases
    }

    /// The test's full name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The entries of property `number`, as (index, token), in the file's
    /// order.
    pub(crate) fn entries(&self, number: i64) -> Vec<(usize, String)> {
        self.entries
            .iter()
            .filter(|entry| entry.property == number)
            .map(|entry| (entry.index, entry.token.clone()))
            .collect()
    }

    /// Records the verdict on entry `index`, with the debug text of the
    /// values its replay drew, one per rendered draw (D-1974).
    pub(crate) fn verdict(&self, index: usize, verdict: Verdict, draws: Vec<String>) {
        self.results.lock().verdicts.push((index, verdict, draws));
    }

    /// Records a new or replacing entry (D-1973).
    pub(crate) fn record(&self, recorded: Recorded) {
        self.results.lock().recorded.push(recorded);
    }

    /// Notes that property `number` started.
    fn started(&self, number: i64) {
        let mut results = self.results.lock();
        results.started = results.started.max(number);
    }
}

// ---------------------------------------------------------------------
// Numbering (D-1964)

/// Where a group's properties are counted (D-1964): the running flag, the
/// count of started properties, and the test's session, if any. Every
/// group has one, and so has an isolated entry that runs a property.
#[derive(Debug, Default)]
pub(crate) struct PropertyHome {
    /// Set while a property of the group runs (D-1813).
    running: AtomicBool,
    /// The properties started: the number of the last one.
    started: AtomicI64,
    /// The test's session record (D-1830).
    session: Option<Arc<Session>>,
}

impl PropertyHome {
    /// A home with no property started, and `session`.
    pub(crate) fn new(session: Option<Arc<Session>>) -> Arc<Self> {
        Arc::new(Self {
            session,
            ..Self::default()
        })
    }

    /// The session record, if any.
    pub(crate) const fn session(&self) -> Option<&Arc<Session>> {
        self.session.as_ref()
    }

    /// Counts from 1 again, for the REPL's entries (D-1996). The running
    /// flag is left alone.
    pub(crate) fn restart_numbers(&self) {
        self.started.store(0, Ordering::SeqCst);
    }

    /// Sets the running flag and counts a property, or `None` when the
    /// flag was set already: that start is refused and not counted.
    fn try_start(&self) -> Option<i64> {
        self.running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        let number = self
            .started
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        if let Some(session) = &self.session {
            session.started(number);
        }
        Some(number)
    }

    /// Clears the running flag.
    fn finish(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Whether a property of the home runs, for the tests.
    #[cfg(test)]
    pub(crate) fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// The properties started, for the tests.
    #[cfg(test)]
    pub(crate) fn started_count(&self) -> i64 {
        self.started.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------
// The run and its cases

/// The next serial number of a run: never 0, never reused, so a scope's
/// close tells a run that started after its open from the one it saw even
/// when the new run's memory is the old one's.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

/// One running property (D-1986): made by `sys_property_start`, held by
/// the fiber that started it. An `Arc` with a lock inside, so wave 2 can
/// share it with the fibers of a case.
#[derive(Debug)]
pub(crate) struct PropertyRun {
    /// Its serial number, which the slot mirrors.
    serial: u64,
    /// Where it was counted: its running flag is cleared when it ends.
    home: Arc<PropertyHome>,
    /// The open case and the last one. A leaf lock.
    state: Mutex<RunState>,
}

/// The part of a run under its lock.
#[derive(Debug, Default)]
struct RunState {
    /// The open case.
    case: Option<Case>,
    /// Set while `property::draw` runs a generator (D-1966).
    drawing: bool,
    /// The case that ended last, until the next one begins.
    last: Option<Ended>,
}

/// An open case (D-1986).
#[derive(Debug)]
struct Case {
    /// How it reads its choices.
    mode: Mode,
    /// The record it replays; empty for a generated case.
    prefix: Vec<i64>,
    /// The drawn sequence so far, whose length is the cursor (D-1804).
    record: Vec<i64>,
    /// The closed spans, as (start, end) indices into the record.
    spans: Vec<(u32, u32)>,
    /// The starts of the spans open now, innermost last.
    open: Vec<u32>,
    /// The world sequence (D-1804): always empty in wave 1.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wave 2 records the world (D-1804)")
    )]
    world: Vec<i64>,
    /// The fresh-stream state of a generated case.
    stream: u64,
    /// Whether the draws render their lines.
    render: bool,
    /// The rendered draw lines, in order.
    lines: Vec<String>,
    /// The debug text of each rendered draw's value, in order, which the
    /// session hands the host to compare with an entry's `draw:` lines
    /// (D-1974).
    values: Vec<String>,
    /// The labels of the case (D-1817).
    labels: BTreeSet<String>,
    /// Its skip, overrun and too-large marks.
    marks: Marks,
    /// The fiber's hash seed before the case set its own (D-1815).
    outer_seed: Option<u64>,
    /// The case's own capture, when the test's group captures and the run
    /// does not keep its output (D-1962).
    capture: Option<Arc<Capture>>,
    /// The backtrace of the case's latest panic (D-1979), or, once the
    /// case is marked for an interim panic, that panic's (D-1997).
    backtrace: Option<Box<str>>,
}

/// The marks of a case that [`end_case`] turns into [`status`] bits.
#[derive(Debug, Default, Clone, Copy)]
struct Marks {
    /// The skip mark (D-1812).
    skipped: bool,
    /// A read the record could not give (D-1963).
    overrun: bool,
    /// The sink refused a choice past [`MAX_CHOICES`] (D-1805).
    too_large: bool,
    /// The first interim panic the case raised (D-1969), which ends the
    /// case even when a scope of its body caught it (D-1997).
    uncontrolled: Option<Uncontrolled>,
}

/// What [`end_case`] keeps of a case for the accessors.
#[derive(Debug, Default)]
struct Ended {
    /// The drawn record, as consumed.
    record: Vec<i64>,
    /// Its spans.
    spans: Vec<(u32, u32)>,
    /// Its labels, sorted.
    labels: BTreeSet<String>,
    /// Its draw lines.
    lines: Vec<String>,
    /// The debug text of its drawn values.
    values: Vec<String>,
    /// The backtrace of its latest panic.
    backtrace: Option<Box<str>>,
}

/// The property part of a fiber's control block (`FiberConc`): the run
/// the fiber holds, mirrored by its serial for one-load checks, and the
/// home of an isolated entry, which has no group (D-1964).
#[derive(Debug, Default)]
pub(crate) struct PropertySlot {
    /// The serial of the run the fiber holds, or 0: written by the owning
    /// fiber only, under the lock.
    serial: AtomicU64,
    /// The run and the entry's own home. A leaf lock, taken by the owning
    /// fiber only.
    inner: Mutex<SlotInner>,
}

/// The part of a slot under its lock.
#[derive(Debug, Default)]
struct SlotInner {
    /// The run the fiber holds.
    run: Option<Arc<PropertyRun>>,
    /// The home of an isolated entry: its counter and session.
    home: Option<Arc<PropertyHome>>,
}

impl PropertySlot {
    /// Gives an isolated entry its session and a counter of its own
    /// (D-1964): `spawn_entry`, before the entry runs.
    pub(crate) fn set_home(&self, session: Option<Arc<Session>>) {
        self.inner.lock().home = Some(PropertyHome::new(session));
    }

    /// Whether the fiber holds a run: one load.
    #[inline]
    fn holds(&self) -> bool {
        self.serial.load(Ordering::Relaxed) != 0
    }

    /// The run the fiber holds.
    fn run(&self) -> Option<Arc<PropertyRun>> {
        if !self.holds() {
            return None;
        }
        self.inner.lock().run.clone()
    }

    /// Takes the run the fiber holds.
    fn take(&self) -> Option<Arc<PropertyRun>> {
        let mut inner = self.inner.lock();
        self.serial.store(0, Ordering::Relaxed);
        inner.run.take()
    }
}

/// The home of the running fiber's properties: its group's, else the
/// entry's own, made at the first start of an isolated entry that the
/// host gave no session.
fn home_of(me: &ExecCtx) -> Arc<PropertyHome> {
    if let Some(group) = me.conc.group() {
        return Arc::clone(group.property_home());
    }
    let mut inner = me.conc.property.inner.lock();
    Arc::clone(inner.home.get_or_insert_with(|| PropertyHome::new(None)))
}

/// The session record of the running fiber's test (D-1830, D-1964): its
/// group's, else the isolated entry's; `None` without one.
pub(crate) fn session_of(me: &ExecCtx) -> Option<Arc<Session>> {
    if let Some(group) = me.conc.group() {
        return group.property_home().session().cloned();
    }
    let inner = me.conc.property.inner.lock();
    inner.home.as_ref().and_then(|home| home.session().cloned())
}

/// The run of a kernel that needs one; a missing run is a broken invariant
/// of std (D-1986).
fn needed_run(me: &ExecCtx, kernel: &str) -> Arc<PropertyRun> {
    me.conc
        .property
        .run()
        .unwrap_or_else(|| fatal(format_args!("`{kernel}` ran outside a property")))
}

/// Runs `f` on the open case of a kernel that needs one, under the run's
/// lock; a missing run or case is a broken invariant of std.
fn with_case<R>(me: &ExecCtx, kernel: &str, f: impl FnOnce(&mut Case) -> R) -> R {
    let run = needed_run(me, kernel);
    let mut state = run.state.lock();
    let Some(case) = state.case.as_mut() else {
        drop(state);
        fatal(format_args!("`{kernel}` ran outside a case"))
    };
    f(case)
}

/// `sys_property_start`: starts a property on the running fiber and
/// returns its number, from 1 per group (D-1964); 0 when the fiber holds a
/// run already or another property of its group runs, a start that is not
/// counted (D-1813).
pub(crate) fn start(me: &ExecCtx) -> i64 {
    let slot = &me.conc.property;
    if slot.holds() {
        return 0;
    }
    let home = home_of(me);
    let Some(number) = home.try_start() else {
        return 0;
    };
    let run = Arc::new(PropertyRun {
        serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
        home,
        state: Mutex::new(RunState::default()),
    });
    let mut inner = slot.inner.lock();
    slot.serial.store(run.serial, Ordering::Relaxed);
    inner.run = Some(run);
    number
}

/// `sys_property_end`: ends a property that passed. A case still open is
/// ended as a scope's close ends it ([`restore_at_close`]).
pub(crate) fn end(me: &ExecCtx) {
    let run = needed_run(me, "property::sys_property_end");
    close_run(me, &run);
}

/// The method `sys_fail` calls (D-1979): ends the run as [`end`] does,
/// after it takes the last case's backtrace when `attach`, and returns
/// that backtrace. A case still open is ended first, as [`end_case`]
/// ends it. Nothing of the run is left on the fiber afterwards.
fn fail(me: &ExecCtx, attach: bool) -> Option<Box<str>> {
    let run = needed_run(me, "property::sys_fail");
    let open = run.state.lock().case.is_some();
    if open {
        end_case(me);
    }
    let backtrace = {
        let mut state = run.state.lock();
        if attach {
            state.last.as_mut().and_then(|last| last.backtrace.take())
        } else {
            None
        }
    };
    close_run(me, &run);
    backtrace
}

/// The report of a failing property (D-1825, D-1965), which `sys_fail`
/// raises: kind [`PanicKind::Property`], `message` as given, located at
/// `location`, with the last case's backtrace when `attach` (D-1979). It
/// ends the run first ([`fail`]).
pub(crate) fn fail_report(
    me: &ExecCtx,
    message: &str,
    location: &str,
    attach: bool,
) -> PanicReport {
    let backtrace = fail(me, attach);
    PanicReport::new(PanicKind::Property, Some(message), location).with_backtrace(backtrace)
}

/// Removes `run` from the fiber and clears its home's running flag. A case
/// still open puts the fiber's hash seed back and drops its capture.
fn close_run(me: &ExecCtx, run: &PropertyRun) {
    let case = run.state.lock().case.take();
    if let Some(case) = case
        && let Some(seed) = case.outer_seed
    {
        me.replace_seed(seed);
    }
    me.conc.property.take();
    run.home.finish();
}

/// `sys_case_begin`: opens a case on the fiber's run, in `mode`, with
/// `prefix` copied in and the fresh-stream state `stream`. With
/// `keep_output` false and a group that captures, the case writes into a
/// capture of its own (D-1962). Clears the last case.
pub(crate) fn begin(
    me: &ExecCtx,
    mode: Mode,
    prefix: Vec<i64>,
    stream: u64,
    render: bool,
    keep_output: bool,
) {
    let run = needed_run(me, "property::sys_case_begin");
    let captures = !keep_output
        && me
            .conc
            .group()
            .is_some_and(|group| group.capture().is_some());
    let capture = captures.then(Capture::new);
    let mut state = run.state.lock();
    if state.case.is_some() {
        drop(state);
        fatal(format_args!("`property::sys_case_begin` ran inside a case"));
    }
    state.last = None;
    state.drawing = false;
    state.case = Some(Case {
        mode,
        prefix,
        record: Vec::new(),
        spans: Vec::new(),
        open: Vec::new(),
        world: Vec::new(),
        stream,
        render,
        lines: Vec::new(),
        values: Vec::new(),
        labels: BTreeSet::new(),
        marks: Marks::default(),
        outer_seed: None,
        capture,
        backtrace: None,
    });
}

/// `sys_case_note`, the sink (D-1986): a choice `n >= 0` is appended,
/// and refused with `false` once the record would pass [`MAX_CHOICES`],
/// which marks the case too large; -1 opens a span and -2 closes the
/// innermost one.
pub(crate) fn note(me: &ExecCtx, note: i64) -> bool {
    with_case(me, "property::sys_case_note", |case| match note {
        -1 => {
            case.open.push(cursor(case));
            true
        }
        -2 => {
            if let Some(start) = case.open.pop() {
                case.spans.push((start, cursor(case)));
            }
            true
        }
        choice if choice >= 0 => {
            if case.record.len() >= MAX_CHOICES {
                case.marks.too_large = true;
                return false;
            }
            case.record.push(choice);
            true
        }
        _ => fatal(format_args!(
            "`property::sys_case_note` got the note {note}"
        )),
    })
}

/// The record's length as a span index.
fn cursor(case: &Case) -> u32 {
    u32::try_from(case.record.len()).unwrap_or(u32::MAX)
}

/// `sys_case_read`: the next choice of a replayed case, at the cursor, for
/// a choice from 0 to `bound` (D-1963). A lenient case reads a value above
/// the bound as the bound; a strict one, and a read past the prefix in
/// either mode, is an overrun: -1, and the case is marked. Nothing else
/// changes: the sink appends what the generator chose.
pub(crate) fn read(me: &ExecCtx, bound: i64) -> i64 {
    with_case(me, "property::sys_case_read", |case| {
        if case.mode == Mode::Generate {
            fatal(format_args!(
                "`property::sys_case_read` ran in a generated case"
            ));
        }
        let lenient = case.mode == Mode::Lenient;
        let read = case
            .prefix
            .get(case.record.len())
            .copied()
            .filter(|&value| value >= 0 && bound >= 0)
            .and_then(|value| {
                if value <= bound {
                    Some(value)
                } else {
                    lenient.then_some(bound)
                }
            });
        read.unwrap_or_else(|| {
            case.marks.overrun = true;
            -1
        })
    })
}

/// `sys_case_draw_begin`: -1 outside a case, -2 while a draw runs (the
/// caller panics, D-1966); otherwise marks a draw running and returns bit
/// 0 for a case that renders its draws and bit 1 for a replayed one.
pub(crate) fn draw_begin(me: &ExecCtx) -> i64 {
    let Some(run) = me.conc.property.run() else {
        return -1;
    };
    let mut state = run.state.lock();
    let Some((render, replays)) = state
        .case
        .as_ref()
        .map(|case| (case.render, case.mode.replays()))
    else {
        return -1;
    };
    if state.drawing {
        return -2;
    }
    state.drawing = true;
    i64::from(render) | (i64::from(replays) << 1)
}

/// `sys_case_draw_end`: the draw is over; `line`, when not empty, is
/// appended to the case's draw lines, and `value`, the debug text of the
/// drawn value that the line shows, to its values (D-1974).
pub(crate) fn draw_end(me: &ExecCtx, line: String, value: String) {
    let run = needed_run(me, "property::sys_case_draw_end");
    let mut state = run.state.lock();
    state.drawing = false;
    let Some(case) = state.case.as_mut() else {
        drop(state);
        fatal(format_args!(
            "`property::sys_case_draw_end` ran outside a case"
        ))
    };
    if !line.is_empty() {
        case.lines.push(line);
        case.values.push(value);
    }
}

/// `sys_case_stream`: the fresh-stream state of the case.
pub(crate) fn stream(me: &ExecCtx) -> u64 {
    with_case(me, "property::sys_case_stream", |case| case.stream)
}

/// `sys_case_set_stream`: stores the fresh-stream state after a split.
pub(crate) fn set_stream(me: &ExecCtx, state: u64) {
    with_case(me, "property::sys_case_set_stream", |case| {
        case.stream = state;
    });
}

/// `sys_case_skip`: sets the skip mark (D-1812).
pub(crate) fn skip(me: &ExecCtx) {
    with_case(me, "property::sys_case_skip", |case| {
        case.marks.skipped = true;
    });
}

/// `sys_case_label`: adds a label to the case (D-1817).
pub(crate) fn label(me: &ExecCtx, text: String) {
    with_case(me, "property::sys_case_label", |case| {
        case.labels.insert(text);
    });
}

/// `sys_case_open`: whether the running fiber has an open case.
pub(crate) fn case_open(me: &ExecCtx) -> bool {
    me.conc
        .property
        .run()
        .is_some_and(|run| run.state.lock().case.is_some())
}

/// `sys_case_hash_seed`: makes `seed` the fiber's hash seed for the case
/// (D-1815), keeping the outer one, which [`end_case`] puts back.
pub(crate) fn hash_seed(me: &ExecCtx, seed: u64) {
    with_case(me, "property::sys_case_hash_seed", |case| {
        let outer = me.replace_seed(seed);
        case.outer_seed.get_or_insert(outer);
    });
}

/// `sys_case_end`: ends the open case. Puts the fiber's hash seed back,
/// drops the case's capture, and keeps the record, spans, labels, lines
/// and backtrace for the accessors. Returns the [`status`] bits: skipped
/// (a too-large case is skipped too, D-1805), overrun, too large, for a
/// strict case choices of the prefix left unread, and the bit of the
/// first interim panic the case raised (D-1997).
pub(crate) fn end_case(me: &ExecCtx) -> i64 {
    let run = needed_run(me, "property::sys_case_end");
    let (case, bits) = {
        let mut state = run.state.lock();
        let Some(case) = state.case.take() else {
            drop(state);
            fatal(format_args!("`property::sys_case_end` ran outside a case"))
        };
        state.drawing = false;
        let unread = case.mode == Mode::Strict && case.record.len() < case.prefix.len();
        let marks = case.marks;
        let bits = [
            (marks.skipped || marks.too_large, status::SKIPPED),
            (marks.overrun, status::OVERRUN),
            (marks.too_large, status::TOO_LARGE),
            (unread, status::UNREAD),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |bits, (_, bit)| bits | bit)
            | marks.uncontrolled.map_or(0, Uncontrolled::status_bit);
        let Case {
            record,
            spans,
            labels,
            lines,
            values,
            backtrace,
            outer_seed,
            capture,
            ..
        } = case;
        state.last = Some(Ended {
            record,
            spans,
            labels,
            lines,
            values,
            backtrace,
        });
        ((outer_seed, capture), bits)
    };
    let (outer_seed, capture) = case;
    if let Some(seed) = outer_seed {
        me.replace_seed(seed);
    }
    // The case's output goes with it (D-1962), after the run's lock.
    drop(capture);
    bits
}

/// Reads the last case of the fiber's run with `f`; nothing when no case
/// has ended since the last began.
fn with_last<R: Default>(me: &ExecCtx, kernel: &str, f: impl FnOnce(&mut Ended) -> R) -> R {
    let run = needed_run(me, kernel);
    let mut state = run.state.lock();
    state.last.as_mut().map_or_default(f)
}

/// `sys_run_labels`: the labels of the last case, sorted.
pub(crate) fn last_labels(me: &ExecCtx) -> Vec<String> {
    with_last(me, "property::sys_run_labels", |last| {
        last.labels.iter().cloned().collect()
    })
}

/// `sys_run_draws`: the draw lines of the last case, each ending in a
/// newline.
pub(crate) fn last_draws(me: &ExecCtx) -> String {
    with_last(me, "property::sys_run_draws", |last| {
        last.lines.iter().fold(String::new(), |mut text, line| {
            text.push_str(line);
            text.push('\n');
            text
        })
    })
}

/// The debug text of the values the last case drew, which the session
/// copies (D-1974): for `kernel`, the session kernel that asks, named by
/// a broken invariant's message.
pub(crate) fn last_values(me: &ExecCtx, kernel: &str) -> Vec<String> {
    with_last(me, kernel, |last| last.values.clone())
}

/// `sys_run_record`: the drawn record of the last case, as consumed.
pub(crate) fn last_record(me: &ExecCtx) -> Vec<i64> {
    with_last(me, "property::sys_run_record", |last| last.record.clone())
}

/// `sys_run_spans`: the spans of the last case, as (start, end) indices
/// into its record.
pub(crate) fn last_spans(me: &ExecCtx) -> Vec<(i64, i64)> {
    with_last(me, "property::sys_run_spans", |last| {
        last.spans
            .iter()
            .map(|&(start, end)| (i64::from(start), i64::from(end)))
            .collect()
    })
}

// ---------------------------------------------------------------------
// The session's entries, verdicts and recorded cases (D-1830)

/// The codes of `sys_session_verdict` (D-1974, D-1989, D-1995).
pub(crate) mod verdict_code {
    /// The entry's replay passed and followed its record.
    pub(crate) const PASSED: i64 = 0;
    /// The entry's replay failed.
    pub(crate) const FAILED: i64 = 1;
    /// The entry's record could not be followed, or its case was skipped
    /// (D-1963, D-1994).
    pub(crate) const UNFOLLOWABLE: i64 = 2;
    /// The entry's replay failed, and the confirming run of its shrunk case
    /// was not deterministic: a `Failed` verdict with no drawn text, so the
    /// entry stays as it was (D-1995).
    pub(crate) const NOT_DETERMINISTIC: i64 = 3;
}

/// `sys_session_entries`: the entries of property `number` in the
/// running fiber's session, as (index, token) in the file's order; none
/// without a session (D-1829, D-1830).
pub(crate) fn session_entries(me: &ExecCtx, number: i64) -> Vec<(usize, String)> {
    session_of(me).map_or_default(|session| session.entries(number))
}

/// `sys_session_verdict`: the verdict of [`verdict_code`] `code` on entry
/// `index`, with the debug text of the values the last case drew for a
/// passing or failing replay, so the host compares and fills the text
/// (D-1974). Nothing without a session.
pub(crate) fn session_verdict(me: &ExecCtx, index: i64, code: i64) {
    const KERNEL: &str = "property::sys_session_verdict";
    let Some(session) = session_of(me) else {
        return;
    };
    let index = usize::try_from(index)
        .unwrap_or_else(|_| fatal(format_args!("`{KERNEL}` got the entry {index}")));
    let (verdict, draws) = match code {
        verdict_code::PASSED => (Verdict::Passed, last_values(me, KERNEL)),
        verdict_code::FAILED => (Verdict::Failed, last_values(me, KERNEL)),
        verdict_code::UNFOLLOWABLE => (Verdict::Unfollowable, Vec::new()),
        verdict_code::NOT_DETERMINISTIC => (Verdict::Failed, Vec::new()),
        _ => fatal(format_args!("`{KERNEL}` got the verdict {code}")),
    };
    session.verdict(index, verdict, draws);
}

/// `sys_session_record`: a failing case of property `number` with
/// `token` and the debug text of the values the last case, the reported
/// run, drew: a new entry when `replaces` is -1, else the one that
/// replaces entry `replaces` (D-1973). Nothing without a session.
pub(crate) fn session_record(me: &ExecCtx, number: i64, token: String, replaces: i64) {
    const KERNEL: &str = "property::sys_session_record";
    let Some(session) = session_of(me) else {
        return;
    };
    let replaces = match replaces {
        -1 => None,
        index => Some(
            usize::try_from(index)
                .unwrap_or_else(|_| fatal(format_args!("`{KERNEL}` got the entry {index}"))),
        ),
    };
    let draws = last_values(me, KERNEL);
    session.record(Recorded {
        property: number,
        token,
        draws,
        replaces,
    });
}

// ---------------------------------------------------------------------
// Hooks

/// The capture of the fiber's open case, for `capture::current` once it
/// found that the group captures (D-1962): `None` at one load when the
/// fiber holds no run.
#[inline]
pub(crate) fn case_capture(me: &ExecCtx) -> Option<Arc<Capture>> {
    if !me.conc.property.holds() {
        return None;
    }
    case_capture_cold(me)
}

/// [`case_capture`] when the fiber holds a run. The run's lock is released
/// before the caller takes the capture's.
#[cold]
#[inline(never)]
fn case_capture_cold(me: &ExecCtx) -> Option<Arc<Capture>> {
    let run = me.conc.property.run()?;
    let state = run.state.lock();
    state.case.as_ref().and_then(|case| case.capture.clone())
}

/// Whether a panic that starts on the fiber may keep its backtrace
/// (D-1979): the fiber holds a run, at one load. `record::start_panic`
/// asks it before it copies a report's backtrace, so a fiber outside any
/// property copies nothing.
#[inline]
pub(crate) fn keeps_backtrace(me: &ExecCtx) -> bool {
    me.conc.property.holds()
}

/// Keeps `backtrace`, the backtrace of a panic that just started on the
/// fiber, in its open case (D-1979): `record::start_panic` calls it only
/// for a report that has one (with `CHEBY_BACKTRACE=1`) and only when
/// [`keeps_backtrace`] said yes, after the record's lock is released.
///
/// A case marked for an interim panic keeps that panic's backtrace
/// (D-1997): the mark drops what the case kept before, and the first
/// backtrace after it, that of the panic the mark raises, stays.
///
/// The case keeps the backtrace cut at its scope ([`cut_at_case_scope`],
/// D-1999, D-2009), so the report shows the body's frames only.
#[cold]
#[inline(never)]
pub(crate) fn keep_backtrace(me: &ExecCtx, backtrace: Box<str>) {
    let Some(run) = me.conc.property.run() else {
        return;
    };
    let mut state = run.state.lock();
    if let Some(case) = state.case.as_mut()
        && (case.marks.uncontrolled.is_none() || case.backtrace.is_none())
    {
        let cut = cut_at_case_scope(&backtrace).map_or(backtrace, Box::from);
        case.backtrace = Some(cut);
    }
}

/// The function of `std/property.cheby` that opens a case's scope: the
/// frame where the kept backtrace is cut (D-1999, D-2009). A std function
/// has no location, so its line is `  in std::property::run_body`.
pub(crate) const CASE_SCOPE_OPENER: &str = "std::property::run_body";

/// The line under the heading of a kept backtrace that the cut left
/// without a frame (D-2020, refines D-2009): a body whose last call
/// panics in a kernel, such as `result::expect` in tail position, has no
/// frame of its own, and the runner's frames inward of the case's scope
/// are not shown (D-1999). Indented as the frame lines and the no-frames
/// line of a panic raised in runtime code ([`crate::backtrace`], D-2007).
pub(crate) const TAIL_CALLED: &str = "  <no frames: tail calls replaced the body's frames>";

/// The modules whose frames run a case, each with its `::` (D-1999): the
/// cut drops their frames inward of the case's scope up to the first frame
/// of other code.
const RUNNER_MODULES: [&str; 3] = ["std::property::", "std::random::", "std::fiber::"];

/// The function a backtrace line names, `None` for a line that is no
/// frame's (the heading, a fold, the walk's end).
fn frame_function(line: &str) -> Option<&str> {
    line.strip_prefix("  in ")
}

/// Whether a frame's function, with its location if any, is one of the
/// runner's modules. A test is named `<module> "<name>"`, so the body of
/// a test in one of these modules is no runner frame.
fn runs_the_case(function: &str) -> bool {
    RUNNER_MODULES
        .iter()
        .any(|module| function.starts_with(module))
}

/// `backtrace`, the text of [`crate::backtrace`], cut for the report of a
/// property (D-1999, D-2009): the frame of [`CASE_SCOPE_OPENER`] (its
/// innermost one) and everything outward of it go, the walk's last lines
/// included, and so do the frames of `std::property`, `std::random` and
/// `std::fiber` inward of it up to the first frame of other code, each
/// with its `(repeated …)` line. So a panic in the body keeps the body's
/// frames and those it called, and one raised while `for_all` draws, in a
/// function given to a generator, keeps that function's frames and those
/// of `std::gen`. When every frame inward of the opener is the runner's,
/// as for a body that raises a caught panic again with `fiber::raise` in
/// tail position, the innermost one stays (`in std::fiber::raise`), so
/// that report keeps a frame (refines D-2009), unless it is a frame of
/// `std::property`: a body whose last call panics in a kernel leaves the
/// runner's closure that called it innermost (`for_all_at::{fn#0}`), and
/// no function of `std::property` is shown (D-1999). When the cut leaves
/// no frame, the heading is followed by [`TAIL_CALLED`], so the report
/// says why it shows none (D-2020). `None` when no line names the
/// opener, as for the no-frames line of a panic raised in runtime code
/// ([`crate::backtrace`]) or a walk capped before the case's scope, inside
/// the body: the text is then kept as it is, with the walk's last lines
/// and their count.
pub(crate) fn cut_at_case_scope(backtrace: &str) -> Option<String> {
    let lines: Vec<&str> = backtrace.lines().collect();
    let opener = lines.iter().position(|line| {
        frame_function(line).is_some_and(|function| function == CASE_SCOPE_OPENER)
    })?;
    let mut keep = opener;
    // `keep` stays above 0: line 0 is the heading, which is no frame.
    while let Some(&line) = keep.checked_sub(1).and_then(|at| lines.get(at)) {
        let function = match frame_function(line) {
            Some(function) => Some(function),
            // A fold line repeats the frame line directly above it.
            None if line.starts_with("  (repeated ") => keep
                .checked_sub(2)
                .and_then(|at| lines.get(at))
                .and_then(|above| frame_function(above)),
            None => None,
        };
        match function {
            Some(function) if runs_the_case(function) => keep = keep.saturating_sub(1),
            Some(_) | None => break,
        }
    }
    // Only the runner's frames were inward of the opener: the innermost
    // stays, without the fold line under it, unless it is one of
    // `std::property`'s own (D-1999).
    let innermost_shown = lines
        .get(1)
        .and_then(|line| frame_function(line))
        .is_some_and(|function| !function.starts_with(RUNNER_MODULES[0]));
    if keep <= 1 && opener > 1 && innermost_shown {
        keep = 2;
    }
    let mut cut = String::with_capacity(backtrace.len());
    for line in lines.get(..keep).unwrap_or_default() {
        cut.push_str(line);
        cut.push('\n');
    }
    // No frame is left: the heading alone would tell nothing (D-2020).
    if keep <= 1 {
        cut.push_str(TAIL_CALLED);
        cut.push('\n');
    }
    Some(cut)
}

/// The word a scope's open records (`context::ScopeSaved`, D-1986): 0 when
/// the fiber holds no run, at one load; otherwise the run's serial shifted
/// left by two, with bit 1 set while a case is open and bit 0 while a draw
/// runs.
#[inline]
pub(crate) fn scope_word(me: &ExecCtx) -> u64 {
    let serial = me.conc.property.serial.load(Ordering::Relaxed);
    if serial == 0 {
        return 0;
    }
    scope_word_cold(me, serial)
}

/// [`scope_word`] when the fiber holds a run.
#[cold]
#[inline(never)]
fn scope_word_cold(me: &ExecCtx, serial: u64) -> u64 {
    let (case, drawing) = me.conc.property.run().map_or((false, false), |run| {
        let state = run.state.lock();
        (state.case.is_some(), state.drawing)
    });
    (serial << 2) | (u64::from(case) << 1) | u64::from(drawing)
}

/// Puts the run state back at a scope's close, on every way out (D-1986),
/// from `saved`, the open's [`scope_word`]; `returned` is whether the
/// body returned rather than unwound. One load when the fiber holds no
/// run.
///
/// - The fiber holds the run it held at the open: a draw that started
///   inside the body and did not end (its generator panicked) is over.
///   When the body unwound and a case opened inside it is still open, the
///   unwinding passed through that case, which ends as [`end_case`] ends
///   it (its hash seed back, its capture dropped).
/// - It holds a run that started after the open: a cancellation or an
///   unwinding passed through the property, so its open case ends as
///   above, the run goes and the group's running flag is cleared. A body
///   that returned with such a run left is a broken invariant of std,
///   fatal in debug builds (as I-B's checks are).
///
/// **The runner's invariant.** `std::property` opens its own scopes only
/// inside a case (the `fiber::scope` around a case's body) and never
/// around `sys_case_begin`: a scope it opened between
/// `sys_property_start` and a case's begin would end that case when an
/// unwinding closes it, and the runner's own `sys_case_end` after it would
/// then find no case.
#[inline]
pub(crate) fn restore_at_close(me: &ExecCtx, saved: u64, returned: bool) {
    let serial = me.conc.property.serial.load(Ordering::Relaxed);
    if serial == 0 {
        return;
    }
    restore_cold(me, saved, serial, returned);
}

/// [`restore_at_close`] when the fiber holds a run.
#[cold]
#[inline(never)]
fn restore_cold(me: &ExecCtx, saved: u64, serial: u64, returned: bool) {
    let Some(run) = me.conc.property.run() else {
        return;
    };
    if saved >> 2 != serial {
        if cfg!(debug_assertions) && returned {
            fatal(format_args!(
                "a scope's body returned while a property that started in it still runs"
            ));
        }
        close_run(me, &run);
        return;
    }
    let passed_a_case = {
        let mut state = run.state.lock();
        if saved & 1 == 0 {
            state.drawing = false;
        }
        !returned && saved & 2 == 0 && state.case.is_some()
    };
    if passed_a_case {
        end_case(me);
    }
}

/// Ends a run left on a fiber whose base frame ends (D-1985, D-1986): a
/// fiber cancelled by its owner inside a property,
/// a root that unwound past one. Called beside `context::release`, while
/// the fiber is current. One load when the fiber holds no run.
#[inline]
pub(crate) fn release(me: &ExecCtx) {
    if me.conc.property.holds() {
        release_cold(me);
    }
}

/// [`release`] when the fiber holds a run.
#[cold]
#[inline(never)]
fn release_cold(me: &ExecCtx) {
    if let Some(run) = me.conc.property.run() {
        close_run(me, &run);
    }
}

/// Whether `context::enter` of a context with no stream must push a stream
/// derived from the fiber's (D-1814, D-1961): the fiber has an open case.
/// One load when it holds no run.
#[inline]
pub(crate) fn derives_stream(me: &ExecCtx) -> bool {
    me.conc.property.holds() && case_open(me)
}

/// What a case did that wave 1 does not control (D-1969): each is an
/// interim panic of the case, until wave 2's controlled cases (D-1847).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uncontrolled {
    /// `fiber::spawn`, `fiber::spawn_with_stack` and
    /// `fiber::spawn_detached`, and so `process::run` and
    /// `process::output`, which spawn fibers.
    Fiber,
    /// `time::sleep` and `time::sleep_until` of a span above zero,
    /// `fiber::timeout` and a `select` with a timer arm, also when the span
    /// never ends and nothing is armed (D-1058).
    Timer,
    /// `net::listen`, `net::connect` and the TLS connect.
    Socket,
}

impl Uncontrolled {
    /// The [`status`] bit of `sys_case_end` for a case marked with it
    /// (D-1997).
    pub(crate) const fn status_bit(self) -> i64 {
        match self {
            Self::Fiber => status::SPAWNED,
            Self::Timer => status::ARMED,
            Self::Socket => status::OPENED,
        }
    }

    /// The message of the panic (D-1969).
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::Fiber => "a case spawned a fiber, and controlled cases are not built yet",
            Self::Timer => "a case armed a timer, and controlled cases are not built yet",
            Self::Socket => "a case opened a socket, and controlled cases are not built yet",
        }
    }
}

/// Panics with `what`'s message when the running fiber has an open case
/// (D-1969): an ordinary `Explicit` panic of unknown location (D-732), so
/// the case fails, is shrunk and is reported. The case is marked first, so
/// it fails with this panic even when a scope of its body catches it; a
/// case marked already keeps its first mark (D-1997). A kernel calls it
/// inside its guard before it has reserved, allocated, locked or armed
/// anything, so the raise leaves nothing to undo. One load when the fiber
/// holds no run; a run between its cases does not panic.
#[inline]
pub(crate) fn uncontrolled(me: &ExecCtx, what: Uncontrolled) {
    if me.conc.property.holds() {
        uncontrolled_cold(me, what);
    }
}

/// [`uncontrolled`] when `applies` holds, a test that runs only when the
/// fiber holds a run: a hook whose test is not one load, such as a scan of
/// a select's arms, costs one load when no property runs.
#[inline]
pub(crate) fn uncontrolled_if(me: &ExecCtx, what: Uncontrolled, applies: impl FnOnce() -> bool) {
    if me.conc.property.holds() && applies() {
        uncontrolled_cold(me, what);
    }
}

/// [`uncontrolled`] when the fiber holds a run. The run's lock is
/// released before the raise.
#[cold]
#[inline(never)]
fn uncontrolled_cold(me: &ExecCtx, what: Uncontrolled) {
    if mark(me, what) {
        raise_panic(
            Some(std::ptr::from_ref(me).cast_mut()),
            PanicKind::Explicit,
            Some(what.message()),
        );
    }
}

/// Marks the open case of the fiber's run with `what` (D-1997), unless it
/// is marked already, and drops the backtrace it kept, so the one it keeps
/// next is that of `what`'s panic ([`keep_backtrace`]). Whether a case is
/// open.
fn mark(me: &ExecCtx, what: Uncontrolled) -> bool {
    me.conc.property.run().is_some_and(|run| {
        let mut state = run.state.lock();
        state.case.as_mut().is_some_and(|case| {
            if case.marks.uncontrolled.is_none() {
                case.marks.uncontrolled = Some(what);
                case.backtrace = None;
            }
            true
        })
    })
}

// ---------------------------------------------------------------------
// The kernels of `std::property` (D-1986)

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["property"];

/// One kernel: symbol, address, C parameter types (after the context
/// pointer of a `@std_context` kernel) and C result type.
type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// The kernels of `std::property`, every one `@std_context` (D-692,
/// D-1986): the run, the session's settings, the open case and the last
/// one.
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one entry per kernel of the table of D-1986"
)]
fn all() -> [Entry; 25] {
    [
        (
            "cheby_property_sys_property_start",
            cheby_property_sys_property_start as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_property_end",
            cheby_property_sys_property_end as *const u8,
            &[],
            "()",
        ),
        (
            "cheby_property_sys_session_seed",
            cheby_property_sys_session_seed as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_session_cases",
            cheby_property_sys_session_cases as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_session_name",
            cheby_property_sys_session_name as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_case_begin",
            cheby_property_sys_case_begin as *const u8,
            &["i64", "Word", "u64", "bool", "bool"],
            "()",
        ),
        (
            "cheby_property_sys_case_note",
            cheby_property_sys_case_note as *const u8,
            &["i64"],
            "bool",
        ),
        (
            "cheby_property_sys_case_draw_begin",
            cheby_property_sys_case_draw_begin as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_case_stream",
            cheby_property_sys_case_stream as *const u8,
            &[],
            "u64",
        ),
        (
            "cheby_property_sys_case_set_stream",
            cheby_property_sys_case_set_stream as *const u8,
            &["u64"],
            "()",
        ),
        (
            "cheby_property_sys_case_draw_end",
            cheby_property_sys_case_draw_end as *const u8,
            &["Word", "Word"],
            "()",
        ),
        (
            "cheby_property_sys_case_skip",
            cheby_property_sys_case_skip as *const u8,
            &[],
            "()",
        ),
        (
            "cheby_property_sys_case_label",
            cheby_property_sys_case_label as *const u8,
            &["Word"],
            "()",
        ),
        (
            "cheby_property_sys_case_open",
            cheby_property_sys_case_open as *const u8,
            &[],
            "bool",
        ),
        (
            "cheby_property_sys_case_hash_seed",
            cheby_property_sys_case_hash_seed as *const u8,
            &["i64"],
            "()",
        ),
        (
            "cheby_property_sys_case_end",
            cheby_property_sys_case_end as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_run_labels",
            cheby_property_sys_run_labels as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_run_draws",
            cheby_property_sys_run_draws as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_fail",
            cheby_property_sys_fail as *const u8,
            &["Word", "bool", "Word", "i64", "i64"],
            "Word",
        ),
        (
            "cheby_property_sys_case_read",
            cheby_property_sys_case_read as *const u8,
            &["i64"],
            "i64",
        ),
        (
            "cheby_property_sys_run_record",
            cheby_property_sys_run_record as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_run_spans",
            cheby_property_sys_run_spans as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_session_entries",
            cheby_property_sys_session_entries as *const u8,
            &["i64"],
            "Word",
        ),
        (
            "cheby_property_sys_session_verdict",
            cheby_property_sys_session_verdict as *const u8,
            &["i64", "i64"],
            "()",
        ),
        (
            "cheby_property_sys_session_record",
            cheby_property_sys_session_record as *const u8,
            &["i64", "Word", "i64"],
            "()",
        ),
    ]
}

/// Appends every `std::property` kernel symbol and its address to `out`
/// (plan §4.3.3).
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The C signatures of the kernels, without the context pointer, for the
/// cross-check against `std/property.cheby` (`symbols.rs`).
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    all()
        .iter()
        .map(|kernel| (kernel.0, kernel.2, kernel.3))
        .collect()
}

/// The kernels that take the running fiber's context (`@std_context`,
/// D-692): all of them.
#[cfg(test)]
pub(crate) const CONTEXT_KERNELS: [&str; 25] = [
    "cheby_property_sys_property_start",
    "cheby_property_sys_property_end",
    "cheby_property_sys_session_seed",
    "cheby_property_sys_session_cases",
    "cheby_property_sys_session_name",
    "cheby_property_sys_case_begin",
    "cheby_property_sys_case_note",
    "cheby_property_sys_case_draw_begin",
    "cheby_property_sys_case_stream",
    "cheby_property_sys_case_set_stream",
    "cheby_property_sys_case_draw_end",
    "cheby_property_sys_case_skip",
    "cheby_property_sys_case_label",
    "cheby_property_sys_case_open",
    "cheby_property_sys_case_hash_seed",
    "cheby_property_sys_case_end",
    "cheby_property_sys_run_labels",
    "cheby_property_sys_run_draws",
    "cheby_property_sys_fail",
    "cheby_property_sys_case_read",
    "cheby_property_sys_run_record",
    "cheby_property_sys_run_spans",
    "cheby_property_sys_session_entries",
    "cheby_property_sys_session_verdict",
    "cheby_property_sys_session_record",
];

/// The default number of cases without a session (D-1809, D-1813).
const DEFAULT_CASES: i64 = 100;

/// The text of a borrowed `String` argument of `kernel`; anything else is
/// a broken invariant of std.
///
/// # Safety
///
/// `word` is a live `String`, borrowed.
unsafe fn text_argument(word: Word, kernel: &str) -> String {
    // SAFETY: forwarded from the caller.
    unsafe { string::to_rust_string(word) }
        .unwrap_or_else(|| fatal(format_args!("`{kernel}` got {word:#x}, not a String")))
}

/// `property::sys_property_start`, private: starts a property on the
/// calling fiber and returns its number, from 1 on the fiber's group, or
/// 0 when another property of the group runs (D-1813, D-1964).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_property_start(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        start(me)
    })
}

/// `property::sys_property_end`, private: ends the calling fiber's
/// property, which passed (D-1986).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_property_end(ctx: *mut ExecCtx) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        end(me);
    });
}

/// `property::sys_session_seed`, private: the run's seed, 0 without a
/// session (D-1807, D-1813).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_seed(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        session_of(me).map_or(0, |session| session.seed())
    })
}

/// `property::sys_session_cases`, private: the default number of cases,
/// 100 without a session (D-1809, D-1813).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_cases(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        session_of(me).map_or(DEFAULT_CASES, |session| session.cases())
    })
}

/// `property::sys_session_name`, private: the test's full name, D-541's
/// `module "name"`, owned; `""` without a session (D-1807, D-1813).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_name(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let name = session_of(me).map_or_else(String::new, |session| session.name().to_owned());
        values::string(&name)
    })
}

/// `property::sys_case_begin`, private: opens a case of the calling
/// fiber's property in mode `mode` (0 generate, 1 lenient, 2 strict),
/// with `prefix` copied in and the fresh-stream state `stream`; `render`
/// says whether its draws render their lines, and `keep_output` whether
/// it writes to the test's capture rather than to one of its own (D-1962,
/// D-1963, D-1986).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `prefix` a live `List<Int>`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_begin(
    ctx: *mut ExecCtx,
    mode: i64,
    prefix: Word,
    stream: u64,
    render: bool,
    keep_output: bool,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let mode = Mode::from_code(mode).unwrap_or_else(|| {
            fatal(format_args!(
                "`property::sys_case_begin` got the mode {mode}"
            ))
        });
        // SAFETY: `prefix` is a live list of `Int`s, borrowed.
        let prefix: Vec<i64> = unsafe { list::iter(prefix) }
            // SAFETY: each element is an `Int`.
            .map(|choice| unsafe { values::word_to_i64(choice) })
            .collect();
        begin(me, mode, prefix, stream, render, keep_output);
    });
}

/// `property::sys_case_note`, private: the sink of the case's draws
/// (D-1986). A choice `note >= 0` is appended, and `false` refuses it once
/// the case has made 10,000 (D-1805); -1 opens a span and -2 closes one.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_note(ctx: *mut ExecCtx, note: i64) -> bool {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        self::note(me, note)
    })
}

/// `property::sys_case_draw_begin`, private: -1 outside a case, -2 while a
/// draw runs (D-1966); otherwise a draw starts, and bit 0 says that the
/// case renders its draws and bit 1 that it replays a record.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_draw_begin(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        draw_begin(me)
    })
}

/// `property::sys_case_stream`, private: the fresh-stream state of the
/// open case, which `draw_at` splits before each draw.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_stream(ctx: *mut ExecCtx) -> u64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        stream(me)
    })
}

/// `property::sys_case_set_stream`, private: stores the fresh-stream state
/// that the split left.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_set_stream(ctx: *mut ExecCtx, state: u64) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        set_stream(me, state);
    });
}

/// `property::sys_case_draw_end`, private: the draw is over, and `line`,
/// when not empty, is the case's next draw line (D-1826), and `value` the
/// debug text of the value it shows (D-1974).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `line` and `value` are live
/// `String`s, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_draw_end(
    ctx: *mut ExecCtx,
    line: Word,
    value: Word,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let line = unsafe { text_argument(line, "property::sys_case_draw_end") };
        // SAFETY: as above.
        let value = unsafe { text_argument(value, "property::sys_case_draw_end") };
        draw_end(me, line, value);
    });
}

/// `property::sys_case_skip`, private: sets the open case's skip mark
/// (D-1812).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_skip(ctx: *mut ExecCtx) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        skip(me);
    });
}

/// `property::sys_case_label`, private: counts the open case under
/// `text` (D-1817).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `text` a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_label(ctx: *mut ExecCtx, text: Word) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let text = unsafe { text_argument(text, "property::sys_case_label") };
        label(me, text);
    });
}

/// `property::sys_case_open`, private: whether the calling fiber has an
/// open case, which `assume` and `label` ask first (D-1813).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_open(ctx: *mut ExecCtx) -> bool {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        case_open(me)
    })
}

/// `property::sys_case_hash_seed`, private: makes `seed`, choice 1 of the
/// case, the calling fiber's hash seed until the case ends (D-1815,
/// D-1961).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_hash_seed(ctx: *mut ExecCtx, seed: i64) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        hash_seed(me, seed.cast_unsigned());
    });
}

/// `property::sys_case_end`, private: ends the open case and returns its
/// [`status`] bits (D-1986).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_end(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        end_case(me)
    })
}

/// `property::sys_run_labels`, private: the labels of the case that ended
/// last, sorted, owned (D-1817).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_labels(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let labels = last_labels(me);
        list::from_iter(labels.iter().map(|text| values::string(text)))
    })
}

/// `property::sys_run_draws`, private: the draw lines of the case that
/// ended last, each ending in a newline, owned (D-1826).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_draws(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let draws = last_draws(me);
        values::string(&draws)
    })
}

/// `property::sys_fail`, private: ends the calling fiber's property, which
/// failed, and panics with `report` as its message, a panic of kind
/// [`PanicKind::Property`] located at `path:line:column`, the place of
/// the property's call (D-1825, D-1965). With `attach`, the report keeps
/// the backtrace of the case that ended last (D-1979, D-1990). Nothing of
/// the run is left on the fiber when the panic unwinds. Its C result is
/// the uniform word of `Never`, which it returns only to the caller's flag
/// test (D-1293).
///
/// # Safety
///
/// `ctx` is the running fiber's context, and `report` and `path` are live
/// `String`s, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_fail(
    ctx: *mut ExecCtx,
    report: Word,
    attach: bool,
    path: Word,
    line: i64,
    column: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let message = unsafe { text_argument(report, "property::sys_fail") };
        // SAFETY: as above.
        let path = unsafe { text_argument(path, "property::sys_fail") };
        let report = fail_report(me, &message, &format!("{path}:{line}:{column}"), attach);
        // SAFETY: `ctx` is the running fiber's control block, and nothing
        // between this frame and generated code needs dropping: the guard
        // returns at once, and generated code tests the flag.
        unsafe { raise_prepared_from_runtime(ctx, report) };
        0
    })
}

/// `property::sys_case_read`, private: the next choice of a replayed
/// case for a choice from 0 to `bound`, under the case's mode, or -1
/// when the record cannot give it, which marks the case overrun (D-1963).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_read(ctx: *mut ExecCtx, bound: i64) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        read(me, bound)
    })
}

/// `property::sys_run_record`, private: the drawn record of the case
/// that ended last, as consumed, owned (D-1803, D-1987).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_record(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let record = last_record(me);
        list::from_iter(record.into_iter().map(values::int_word))
    })
}

/// `property::sys_run_spans`, private: the spans of the case that ended
/// last, as `(start, end)` indices into its record, owned (D-1987).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_spans(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let spans = last_spans(me);
        list::from_iter(
            spans.into_iter().map(|(start, end)| {
                values::tuple(&[values::int_word(start), values::int_word(end)])
            }),
        )
    })
}

/// `property::sys_session_entries`, private: the entries of the failure
/// file for property `number` of the calling fiber's test, as `(index,
/// token)` pairs in the file's order, owned; `[]` without a session
/// (D-1829, D-1830).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_entries(
    ctx: *mut ExecCtx,
    number: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let entries = session_entries(me, number);
        list::from_iter(entries.into_iter().map(|(index, token)| {
            let index = i64::try_from(index).unwrap_or_else(|_| {
                fatal(format_args!(
                    "`property::sys_session_entries` has the entry {index}"
                ))
            });
            values::tuple(&[values::int_word(index), values::string(&token)])
        }))
    })
}

/// `property::sys_session_verdict`, private: the verdict `verdict` on
/// entry `index` of the calling fiber's session (0 passed, 1 failed, 2
/// unfollowable, 3 failed with a confirming run that was not
/// deterministic), with the draw text of the case that ended last
/// (D-1974, D-1989, D-1995).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_verdict(
    ctx: *mut ExecCtx,
    index: i64,
    verdict: i64,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        session_verdict(me, index, verdict);
    });
}

/// `property::sys_session_record`, private: records the failing case of
/// property `number` with `token` and the draw text of the case that
/// ended last, as a new entry when `replaces` is -1, else as the one that
/// replaces entry `replaces` (D-1973).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `token` a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_session_record(
    ctx: *mut ExecCtx,
    number: i64,
    token: Word,
    replaces: i64,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let token = unsafe { text_argument(token, "property::sys_session_record") };
        session_record(me, number, token, replaces);
    });
}

/// The run the running fiber holds, for the tests.
#[cfg(test)]
pub(crate) fn holds_run(me: &ExecCtx) -> bool {
    me.conc.property.run().is_some()
}

/// Whether a draw runs on the fiber's run, for the tests.
#[cfg(test)]
pub(crate) fn drawing(me: &ExecCtx) -> bool {
    me.conc
        .property
        .run()
        .is_some_and(|run| run.state.lock().drawing)
}

/// The world sequence of the open case, for the tests.
#[cfg(test)]
pub(crate) fn world(me: &ExecCtx) -> Vec<i64> {
    with_case(me, "world", |case| case.world.clone())
}

/// The backtrace the open case keeps, for the tests.
#[cfg(test)]
pub(crate) fn case_backtrace(me: &ExecCtx) -> Option<String> {
    with_case(me, "case_backtrace", |case| {
        case.backtrace.as_deref().map(str::to_owned)
    })
}

/// The backtrace the last case keeps, for the tests.
#[cfg(test)]
pub(crate) fn last_backtrace(me: &ExecCtx) -> Option<String> {
    with_last(me, "last_backtrace", |last| {
        last.backtrace.as_deref().map(str::to_owned)
    })
}

#[cfg(test)]
#[path = "property_tests.rs"]
pub(crate) mod tests;
