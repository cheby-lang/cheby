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
//! [`begin_case`] copies in and [`read`] reads by index, the drawn record and
//! its spans, which the sink ([`note`]) appends, so the record's length is
//! the cursor, the fresh-stream state, the draw lines, the labels, the
//! skip and overrun marks, the outer hash seed (D-1815) and the backtrace
//! of its last panic (D-1979), and the case's object in the scheduler
//! (`sched::case`, D-2038), which holds its id, its fibers, its world, its
//! ending and its group, whose capture is the case's (D-1962, D-2040).
//! [`end_case_told`] moves what the accessors read into the run's last
//! case, with the world choices the case
//! recorded, which `sys_run_world` gives the token and the shrinker
//! (D-2047), its world lines (`sys_run_world_lines`, D-2029) and the text
//! of its ending (`sys_run_ending`, D-2049).
//!
//! **The case word and the members** (D-2038, D-2040). The body's fiber
//! gets the case's id as its case word when the case begins ([`begin_case`]
//! calls `case::opened`), and loses it when the case ends, on every way out
//! (`case::closing`, from [`end_case_told`] and [`close_run`]). A fiber that a
//! fiber of the case spawns copies the word and becomes a member
//! ([`join_case`]): its slot holds the run and the case's object, with the
//! member flag, so `draw`, `assume` and `label` work on it, and every
//! lookup of a member sees only its own case. A member's end, through
//! [`release`] or [`restore_at_close`], drops only its reference to the
//! run; only the body's fiber ends the run and its cases, whose finish
//! (`case::closing`, D-2051) waits for the members. A property kernel on a
//! member whose case has ended raises the cancellation that the finish
//! began (D-2051). A property started
//! on a member is refused, as on any fiber that holds a run (D-1813).
//! Whether code runs in a case is the case word's test, never
//! [`PropertySlot`]'s, which the runner's fiber also passes between cases.
//!
//! **Hooks.** A fiber that holds no run pays one load at each hook: a
//! scope's open and close
//! ([`scope_word`], [`restore_at_close`]), `context::enter`
//! ([`derives_stream`]), `record::start_panic` when the panic carries a
//! backtrace ([`keeps_backtrace`], before it copies the backtrace) and the
//! base frames ([`release`]).
//!
//! **Uncontrolled endings** (D-1969, D-1847, D-2036, D-2071, D-2215). What a
//! case cannot do in a controlled world on its host ends the case with a
//! panic ([`uncontrolled`], [`Uncontrolled`]): opening a socket, spawning a
//! fiber or arming a timer, on the thread backend only, until M6 (D-2036,
//! D-2215). On a runtime a case's sockets live on its simulated network
//! (`sched/case/net.rs`, D-2222). On the thread backend `net`'s listen and
//! connects, the spawn kernels, the sleep, a timed scope's open and a
//! select with a pending timer arm call it before they reserve, allocate,
//! lock or arm anything, at one load when the fiber holds no run. The panic
//! is the case's ending (D-2049), so a scope of the body that catches it
//! does not save the case (D-1997).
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
use crate::ctx::ExecCtx;
use crate::fiber_ops::running;
use crate::panic::{PanicReport, fatal};
use crate::sched::FiberRef;
use crate::sched::case::{self, CaseRef, CaseSched, EndBacktrace, World};
use crate::sched::case_hooks;
use crate::unwind::guard::guarded;
use crate::unwind::raise::{raise_cancel, raise_panic, raise_prepared_from_runtime};
use crate::{list, string, values};

/// The most choices a case may make (D-1805): the sink refuses the next
/// one, and the case is skipped as too large.
pub(crate) const MAX_CHOICES: usize = 10_000;

/// The bits [`end_case_told`] returns.
pub(crate) mod status {
    /// The case is skipped: `assume(False)`, a rejected draw or a
    /// too-large one (D-1805, D-1812).
    pub(crate) const SKIPPED: i64 = 1;
    /// A replay read past its prefix, or, in strict mode, a choice above
    /// its bound (D-1963). Only the replay modes set it.
    pub(crate) const OVERRUN: i64 = 2;
    /// The case passed [`super::MAX_CHOICES`] (D-1805).
    pub(crate) const TOO_LARGE: i64 = 4;
    /// A strict replay left choices of its prefix unread (D-1963), or
    /// non-zero world choices (D-2047).
    pub(crate) const UNREAD: i64 = 8;
    // 16, 32 and 64 marked wave 1's interim panics (D-1997); they are
    // retired and never reused.
    /// The case ended by one of D-2049's endings, whose text
    /// `sys_run_ending` gives: it takes the place of the body's own end.
    pub(crate) const ENDED: i64 = 128;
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
    /// The target its token names, which the entry's header names too:
    /// `None` when its run recorded no world choice (D-1835, D-2047,
    /// D-2062).
    pub target: Option<RecordedTarget>,
}

/// The target of a recorded case whose run recorded a world choice
/// (D-1835, D-2047).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedTarget {
    Native,
    Js,
}

/// The target bytes of a token that `std::property` passes to
/// `sys_session_record` (D-2062).
pub(crate) mod target_code {
    /// The run recorded no world choice.
    pub(crate) const NONE: i64 = 0;
    /// The native target.
    pub(crate) const NATIVE: i64 = 1;
    /// The JavaScript target.
    pub(crate) const JS: i64 = 2;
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
/// the fiber that started it. An `Arc` with a lock inside, shared with
/// the fibers of its case (D-2040).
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
    /// The case's object in the scheduler (D-2038): its id, its fibers and
    /// its world.
    sched: CaseRef,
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
    /// The backtrace of the case's latest panic on the body's fiber
    /// (D-1979, D-2053), or, once the case has an ending, that of the
    /// ending's panic if it has one (D-1997).
    backtrace: Option<Box<str>>,
    /// The count that `sys_case_tick` reads, 0 until its first reading in
    /// the case: `property::run_parallel` orders the starts and returns of
    /// its commands by it, on every member of the case (D-2203).
    ticks: u64,
    /// The panics of the lists' fibers, the fibers spawned into a scope
    /// that `property::run_parallel` named (D-2199), each with the
    /// backtrace the case keeps for it, one entry for each message and
    /// location, the latest panic's: a raise of a panic with that message
    /// and location, such as the one with which `run_parallel` passes a
    /// list's panic on after its scope has closed, takes that backtrace in
    /// place of its own ([`keep_backtrace`], D-2209, D-2210).
    list_panics: Vec<ListPanic>,
    /// Set by the note [`STEP_NOTE`] inside the open draw, a step of a
    /// machine, until the draw's next read or its end: in a strict replay
    /// whose record has been read to its end, that read reads a stop
    /// (D-2206).
    step: bool,
}

/// A panic of a list's fiber that a case keeps (D-2199).
#[derive(Debug)]
struct ListPanic {
    /// The panic's message.
    message: Box<str>,
    /// The panic's location, `path:line:column`.
    location: Box<str>,
    /// The backtrace kept for it, cut as a member's is
    /// ([`cut_outer_runner_frames`]).
    backtrace: Box<str>,
}

impl Case {
    /// The backtrace kept for the latest panic of a list's fiber with
    /// `message` and `location` (D-2199).
    fn list_backtrace(&self, message: &str, location: &str) -> Option<Box<str>> {
        self.list_panics
            .iter()
            .find(|kept| *kept.message == *message && *kept.location == *location)
            .map(|kept| kept.backtrace.clone())
    }

    /// Keeps `backtrace` for a panic of a list's fiber with `message` and
    /// `location`, in place of an earlier one with both (D-2199): a panic
    /// that a list's fiber catches in a scope of its own and the panic of
    /// another list that the scope then records may share them, and the
    /// later one is the one passed on.
    fn keep_list_panic(&mut self, message: &str, location: &str, backtrace: Box<str>) {
        match self
            .list_panics
            .iter_mut()
            .find(|kept| *kept.message == *message && *kept.location == *location)
        {
            Some(kept) => kept.backtrace = backtrace,
            None => self.list_panics.push(ListPanic {
                message: Box::from(message),
                location: Box::from(location),
                backtrace,
            }),
        }
    }
}

/// The marks of a case that [`end_case_told`] turns into [`status`] bits.
#[derive(Debug, Default, Clone, Copy)]
struct Marks {
    /// The skip mark (D-1812).
    skipped: bool,
    /// A read the record could not give (D-1963).
    overrun: bool,
    /// The sink refused a choice past [`MAX_CHOICES`] (D-1805).
    too_large: bool,
}

/// What [`end_case_told`] keeps of a case for the accessors.
#[derive(Debug, Default)]
struct Ended {
    /// The drawn record, as consumed.
    record: Vec<i64>,
    /// Its world choices, as recorded (D-2047).
    world: Vec<i64>,
    /// Its world lines, each ending in a newline, for a rendered case
    /// (D-2029).
    world_lines: String,
    /// The text of its ending (D-2049), if it had one.
    ending: Option<String>,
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
    /// The serial of the run the fiber holds, or 0: written under the lock,
    /// by the owning fiber, or by its spawner before it is queued
    /// ([`join_case`]).
    serial: AtomicU64,
    /// The run, the case and the entry's own home. A leaf lock, taken by
    /// the owning fiber, and by its spawner before it is queued
    /// ([`join_case`]).
    inner: Mutex<SlotInner>,
}

/// The part of a slot under its lock.
#[derive(Debug, Default)]
struct SlotInner {
    /// The run the fiber holds.
    run: Option<Arc<PropertyRun>>,
    /// The home of an isolated entry: its counter and session.
    home: Option<Arc<PropertyHome>>,
    /// The case the fiber belongs to (D-2038): the open case of the body's
    /// fiber, the case of a member. A member keeps it after its end, until
    /// its control block goes.
    case: Option<CaseRef>,
    /// Whether the fiber is a member of its case that a fiber of the case
    /// spawned, rather than the body's fiber (D-2040).
    member: bool,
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

    /// The run the fiber holds, for the tests.
    #[cfg(test)]
    fn run(&self) -> Option<Arc<PropertyRun>> {
        if !self.holds() {
            return None;
        }
        self.inner.lock().run.clone()
    }

    /// The run the fiber holds and, for a member of a case, the id of its
    /// case, which is the only case it may see (D-2040).
    fn held(&self) -> Option<(Arc<PropertyRun>, Option<u64>)> {
        if !self.holds() {
            return None;
        }
        let inner = self.inner.lock();
        let run = inner.run.clone()?;
        let member_of = inner
            .member
            .then(|| inner.case.as_ref().map_or(0, |case| case.id()));
        Some((run, member_of))
    }

    /// Takes the run the fiber holds, and its case.
    fn take(&self) -> Option<Arc<PropertyRun>> {
        let mut inner = self.inner.lock();
        self.serial.store(0, Ordering::Relaxed);
        inner.case = None;
        inner.member = false;
        inner.run.take()
    }
}

impl RunState {
    /// The open case as a fiber sees it: the body's fiber sees the open
    /// case, a member of case `member_of` only that case (D-2040).
    fn open(&mut self, member_of: Option<u64>) -> Option<&mut Case> {
        self.case
            .as_mut()
            .filter(|case| member_of.is_none_or(|id| case.sched.id() == id))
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

/// The run of a kernel that only the runner calls, on the fiber that
/// started the property; a missing run, or a member of a case, is a broken
/// invariant of std.
fn runner_run(me: &ExecCtx, kernel: &str) -> Arc<PropertyRun> {
    let Some((run, member_of)) = me.conc.property.held() else {
        fatal(format_args!("`{kernel}` ran outside a property"))
    };
    if member_of.is_some() {
        fatal(format_args!(
            "`{kernel}` ran on a fiber that a case spawned"
        ));
    }
    run
}

/// Runs `f` on the open case of a kernel that needs one, under the run's
/// lock: on the body's fiber or a member of the case (D-2040). A missing
/// run or case is a broken invariant of std; a member whose case has ended
/// raises the cancellation ([`ended_member`], D-2051).
fn with_case<R>(me: &ExecCtx, kernel: &str, f: impl FnOnce(&mut Case) -> R) -> R {
    let Some((run, member_of)) = me.conc.property.held() else {
        fatal(format_args!("`{kernel}` ran outside a property"))
    };
    let mut state = run.state.lock();
    let Some(case) = state.open(member_of) else {
        drop(state);
        if member_of.is_some() {
            ended_member(me);
        }
        fatal(format_args!("`{kernel}` ran outside a case"))
    };
    f(case)
}

/// A property kernel (`draw`, `assume`, `label` and the kernels they
/// call) on a member of a case that has ended (D-2051): the member raises
/// the cancellation that the case's finish began when it cancelled the
/// bases of the case's detached fibers, instead of a broken invariant.
/// Called with no lock held.
#[cold]
#[inline(never)]
fn ended_member(me: &ExecCtx) -> ! {
    raise_cancel(Some(std::ptr::from_ref(me).cast_mut()))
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
    let run = runner_run(me, "property::sys_property_end");
    close_run(me, &run);
}

/// The method `sys_fail` calls (D-1979): ends the run as [`end`] does,
/// after it takes the last case's backtrace when `attach`, and returns
/// that backtrace. A case still open is ended first, from outside its body
/// ([`end_case_from_outside`]). Nothing of the run is left on the fiber
/// afterwards.
fn fail(me: &ExecCtx, attach: bool) -> Option<Box<str>> {
    let run = runner_run(me, "property::sys_fail");
    let open = run.state.lock().case.is_some();
    if open {
        end_case_from_outside(me);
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
/// still open puts the fiber's hash seed back and closes, which finishes it
/// (`case::closing`, D-2051).
fn close_run(me: &ExecCtx, run: &PropertyRun) {
    let case = run.state.lock().case.take();
    if let Some(case) = case {
        if let Some(seed) = case.outer_seed {
            me.replace_seed(seed);
        }
        case_hooks::closing(me, &case.sched);
    }
    me.conc.property.take();
    run.home.finish();
}

/// The flags of `sys_case_begin` (D-1962, D-2045, D-2220).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field for each bit of `sys_case_begin`'s flags"
)]
pub(crate) struct CaseFlags {
    /// Bit 1: the draws render their lines.
    pub(crate) render: bool,
    /// Bit 2: the case writes to the test's capture rather than to one of
    /// its own.
    pub(crate) keep_output: bool,
    /// Bit 4: timers race (`with_timer_races`, D-2045).
    pub(crate) races: bool,
    /// Bit 8: the network draws its faults (`with_network_faults`, D-1843,
    /// D-2220).
    pub(crate) faults: bool,
}

impl CaseFlags {
    /// The flags of `bits`, or `None` when a bit is set that is none of
    /// them.
    pub(crate) const fn from_bits(bits: i64) -> Option<Self> {
        if bits & !15 != 0 {
            return None;
        }
        Some(Self {
            render: bits & 1 != 0,
            keep_output: bits & 2 != 0,
            races: bits & 4 != 0,
            faults: bits & 8 != 0,
        })
    }
}

/// `sys_case_begin`: opens a case on the fiber's run, in `mode`, with
/// `prefix` copied in, the world `world` to replay and the fresh-stream
/// state `stream`. With `flags.keep_output` false and a group that
/// captures, the case writes into a capture of its own, its group's
/// (`case::opened`, D-1962, D-2040). Clears
/// the last case. The case's object is made (D-2038): the fiber is its
/// member 1, and gets the case word (`case::opened`) before the case's
/// scope opens.
pub(crate) fn begin_case(
    me: &ExecCtx,
    mode: Mode,
    prefix: Vec<i64>,
    world: Vec<i64>,
    stream: u64,
    flags: CaseFlags,
) {
    let run = runner_run(me, "property::sys_case_begin");
    let sched = CaseSched::begin(
        FiberRef::from_ctx(me),
        World {
            mode,
            prefix: world,
            stream,
            render: flags.render,
            races: flags.races,
            faults: flags.faults,
        },
    );
    {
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
            sched: sched.clone(),
            stream,
            render: flags.render,
            lines: Vec::new(),
            values: Vec::new(),
            labels: BTreeSet::new(),
            marks: Marks::default(),
            outer_seed: None,
            backtrace: None,
            ticks: 0,
            list_panics: Vec::new(),
            step: false,
        });
    }
    me.conc.property.inner.lock().case = Some(sched.clone());
    // A case that panicked inside a check left its level raised (D-2623).
    me.reset_contract_level();
    case::opened(me, &sched, flags.keep_output);
}

/// [`begin_case`] with no world, no timer races and no network faults, as
/// wave 1's tests open a case.
#[cfg(test)]
pub(crate) fn begin(
    me: &ExecCtx,
    mode: Mode,
    prefix: Vec<i64>,
    stream: u64,
    render: bool,
    keep_output: bool,
) {
    let flags = CaseFlags {
        render,
        keep_output,
        races: false,
        faults: false,
    };
    begin_case(me, mode, prefix, Vec::new(), stream, flags);
}

/// `sys_case_enter`: records the innermost scope of the fiber, the
/// runner's `fiber::scope` whose body calls it first, as the case's scope
/// (D-2039). A fiber with no open scope is a broken invariant of std, as
/// a second call in one case is.
pub(crate) fn enter_case(me: &ExecCtx) {
    const KERNEL: &str = "property::sys_case_enter";
    drop(runner_run(me, KERNEL));
    let Some(case) = me.conc.property.inner.lock().case.clone() else {
        fatal(format_args!("`{KERNEL}` ran outside a case"))
    };
    let Some(scope) = me.conc.innermost_scope() else {
        fatal(format_args!("`{KERNEL}` ran outside a scope"))
    };
    case.enter(scope);
}

/// Makes `child`, which `spawner` just made inside a case and has not
/// queued yet, a member of the spawner's case (D-2038, D-2040): it copies
/// the case word, joins the case's members, and holds the run and the
/// case's object with the member flag. A case that has closed takes no
/// member: the child of a member of an ended case is in no case. `sched::create_fiber` calls it
/// when the spawner's case word is set. The spawner's slot lock, the
/// case's lock and the child's slot lock are taken one after another,
/// never two at once.
#[cold]
#[inline(never)]
pub(crate) fn join_case(spawner: &ExecCtx, child: &ExecCtx) {
    let (run, case) = {
        let inner = spawner.conc.property.inner.lock();
        (inner.run.clone(), inner.case.clone())
    };
    let Some(case) = case else {
        return;
    };
    // `join` sets the child's case word, and clears it again under the
    // case's lock if the case closed meanwhile (D-2051); it locates the
    // spawn for the world lines of a rendered case (D-2029).
    if case_hooks::join(spawner, &case, FiberRef::from_ctx(child)).is_none() {
        // A member of an ended case spawned it: it is in no case.
        return;
    }
    let slot = &child.conc.property;
    let mut inner = slot.inner.lock();
    if let Some(run) = run {
        slot.serial.store(run.serial, Ordering::Relaxed);
        inner.run = Some(run);
    }
    inner.case = Some(case);
    inner.member = true;
}

/// The note of `sys_case_note` that marks the open draw as a step of a
/// machine of `std::property` (D-2206): its first read, in a strict
/// replay whose record has been read to its end, reads a stop ([`read`]).
pub(crate) const STEP_NOTE: i64 = -3;

/// The choice that a machine's step reads in place of a read past the end
/// of a strict replay's record (D-2206): the continue flag of
/// `gen::first_step` and `gen::next_step` at 0, which ends the commands
/// of a call, and leaves a list of `run_parallel` empty.
const STEP_STOP: i64 = 0;

/// `sys_case_note`, the sink (D-1986): a choice `n >= 0` is appended,
/// and refused with `false` once the record would pass [`MAX_CHOICES`],
/// which marks the case too large; -1 opens a span and -2 closes the
/// innermost one, also outside a draw, as a machine's step does around
/// its draw and `perform` (D-2205), on the case's one stack of open
/// spans, which every fiber of the case shares (D-2212); [`STEP_NOTE`]
/// marks the open draw as a machine's step in every replay (D-2206), and
/// a strict one, the confirming run of D-1806 included, reads a stop
/// there (D-2212).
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
        STEP_NOTE => {
            case.step = true;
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
/// either mode, is an overrun: -1, and the case is marked. The first read
/// of a machine's step ([`STEP_NOTE`]) past the prefix of a strict case
/// reads [`STEP_STOP`] instead, with no mark (D-2206). Nothing else
/// changes: the sink appends what the generator chose.
pub(crate) fn read(me: &ExecCtx, bound: i64) -> i64 {
    with_case(me, "property::sys_case_read", |case| {
        if case.mode == Mode::Generate {
            fatal(format_args!(
                "`property::sys_case_read` ran in a generated case"
            ));
        }
        let step = std::mem::take(&mut case.step);
        if step
            && case.mode == Mode::Strict
            && bound >= STEP_STOP
            && case.record.len() >= case.prefix.len()
        {
            return STEP_STOP;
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
    let Some((run, member_of)) = me.conc.property.held() else {
        return -1;
    };
    let mut state = run.state.lock();
    let drawing = state.drawing;
    let Some(case) = state.open(member_of) else {
        drop(state);
        if member_of.is_some() {
            ended_member(me);
        }
        return -1;
    };
    if drawing {
        return -2;
    }
    let (render, replays) = (case.render, case.mode.replays());
    // D-2054: the case knows whose draw is open, so a decision inside it
    // has that fiber as its only candidate.
    case.sched.set_drawer(Some(FiberRef::from_ctx(me)));
    state.drawing = true;
    i64::from(render) | (i64::from(replays) << 1)
}

/// `sys_case_draw_end`: the draw is over; `line`, when not empty, is
/// appended to the case's draw lines, and `value`, the debug text of the
/// drawn value that the line shows, to its values (D-1974).
pub(crate) fn draw_end(me: &ExecCtx, line: String, value: String) {
    const KERNEL: &str = "property::sys_case_draw_end";
    let Some((run, member_of)) = me.conc.property.held() else {
        fatal(format_args!("`{KERNEL}` ran outside a property"))
    };
    let mut state = run.state.lock();
    let Some(case) = state.open(member_of) else {
        drop(state);
        if member_of.is_some() {
            ended_member(me);
        }
        fatal(format_args!("`{KERNEL}` ran outside a case"))
    };
    case.sched.set_drawer(None);
    // D-2206: a step's mark lasts no longer than its draw.
    case.step = false;
    if !line.is_empty() {
        case.lines.push(line);
        case.values.push(value);
    }
    state.drawing = false;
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

/// The operation that names the decisions and the waits of the fiber that
/// called `property::run_parallel`, inside the scope it opens for the
/// fibers of its lists (D-2198).
pub(crate) const RUN_PARALLEL: &str = "property::run_parallel";

/// `sys_case_tick`: the case's count, one more than at its last reading,
/// so 1 at the first one in each case; every member reads and bumps the one
/// count (D-2203). No decision point, and no handle to check.
pub(crate) fn tick(me: &ExecCtx) -> i64 {
    with_case(me, "property::sys_case_tick", |case| {
        case.ticks = case.ticks.saturating_add(1);
        i64::try_from(case.ticks).unwrap_or(i64::MAX)
    })
}

/// `sys_case_fiber`: the number of the running fiber in the case's lines,
/// 1 for the body's fiber, then 2, 3, … in spawn order (D-2029, D-2196).
/// No decision point. A fiber of the case that is no member of its object
/// is a broken invariant of std.
pub(crate) fn fiber_number(me: &ExecCtx) -> i64 {
    const KERNEL: &str = "property::sys_case_fiber";
    let fiber = FiberRef::from_ctx(me);
    let number = with_case(me, KERNEL, |case| case.sched.member_number(fiber));
    number.map_or_else(
        || {
            fatal(format_args!(
                "`{KERNEL}` ran on a fiber that is no member of its case"
            ))
        },
        i64::from,
    )
}

/// `sys_case_name_scope`: in a case, names the innermost open scope of
/// the running fiber, the scope that `property::run_parallel` opens for
/// the fibers of its lists, by [`RUN_PARALLEL`] at `place`, the place of
/// the user's call, for that fiber alone while the scope is its innermost
/// open one: its spawns, joins and the scope's close, the spawn place of
/// the lists' fibers, and its line in a deadlock (D-2198,
/// `case_hooks::name_scope`). Also in a case that renders nothing, so that
/// its deadlock lines read as a rendered rerun's do, and the lists'
/// backtraces are kept there too ([`keep_backtrace`]). Nothing outside a
/// case, and no decision point.
pub(crate) fn name_run_parallel(me: &ExecCtx, place: String) {
    case_hooks::name_scope(me, RUN_PARALLEL, Some(place), true);
}

/// `sys_case_label`: adds a label to the case (D-1817).
pub(crate) fn label(me: &ExecCtx, text: String) {
    with_case(me, "property::sys_case_label", |case| {
        case.labels.insert(text);
    });
}

/// `sys_case_open`: whether the running fiber has an open case: for a
/// member, whether its own case is open (D-2040). A member whose case has
/// ended raises the cancellation instead (D-2051).
pub(crate) fn case_open(me: &ExecCtx) -> bool {
    let Some((run, member_of)) = me.conc.property.held() else {
        return false;
    };
    let open = run.state.lock().open(member_of).is_some();
    if !open && member_of.is_some() {
        ended_member(me);
    }
    open
}

/// `sys_case_hash_seed`: makes `seed` the fiber's hash seed for the case
/// (D-1815), keeping the outer one, which [`end_case_told`] puts back. Only
/// the runner calls it, on the body's fiber: on a member it is a broken
/// invariant of std.
pub(crate) fn hash_seed(me: &ExecCtx, seed: u64) {
    const KERNEL: &str = "property::sys_case_hash_seed";
    let run = runner_run(me, KERNEL);
    let mut state = run.state.lock();
    let Some(case) = state.open(None) else {
        drop(state);
        fatal(format_args!("`{KERNEL}` ran outside a case"))
    };
    let outer = me.replace_seed(seed);
    case.outer_seed.get_or_insert(outer);
}

/// [`end_case_told`] for a body that returned a value, as the Rust tests
/// end their cases.
#[cfg(test)]
pub(crate) fn end_case(me: &ExecCtx) -> i64 {
    end_case_told(me, Some(false))
}

/// [`end_case_told`] for a body that `failed` when it returned `Err`,
/// failed or panicked, as `sys_case_end` says: a detached panic in the
/// finish is then dropped, unless the case was skipped, and printed
/// otherwise (D-2090, D-2084, `case::BodyEnd`).
pub(crate) fn end_case_as(me: &ExecCtx, failed: bool) -> i64 {
    end_case_told(me, Some(failed))
}

/// [`end_case_told`] for a case ended from outside its body, which tells
/// nothing of how the body ended: `sys_fail` finds the case open, or an
/// unwinding passes it ([`restore_at_close`]). The case's finish reads
/// [`case::BodyEnd::Unknown`], also when the case is marked skipped.
fn end_case_from_outside(me: &ExecCtx) -> i64 {
    end_case_told(me, None)
}

/// `sys_case_end`: ends the open case. Puts the fiber's hash seed back,
/// finishes the case (`case::closing`, D-2051), which drops the case's
/// capture, and keeps the record, spans, labels, lines and backtrace for
/// the accessors. Returns the [`status`] bits: skipped
/// (a too-large case is skipped too, D-1805), overrun, too large, for a
/// strict case choices of the prefix left unread, drawn or non-zero world
/// choices (D-2047), and [`status::ENDED`] when the case had one of
/// D-2049's endings, whose text the last case keeps. The case closes
/// (`case::closing`) once it is out of the run, with no lock held, and the
/// fiber's slot lets it go. `told` is how the body ended: `Some(failed)`
/// from `sys_case_end` ([`end_case_as`]), `None` from outside the body
/// ([`end_case_from_outside`]).
fn end_case_told(me: &ExecCtx, told: Option<bool>) -> i64 {
    let run = runner_run(me, "property::sys_case_end");
    let (case, bits, end) = {
        let mut state = run.state.lock();
        let Some(case) = state.case.take() else {
            drop(state);
            fatal(format_args!("`property::sys_case_end` ran outside a case"))
        };
        state.drawing = false;
        // The case's world, under its lock, which comes after the run's.
        let world = case.sched.world_end();
        let unread = case.mode == Mode::Strict && case.record.len() < case.prefix.len();
        let marks = case.marks;
        // D-2090: a skipped case shows no failure, so its detached panic in
        // the finish is printed, also when `assume` panicked. The skip comes
        // first here, before an overrun or choices left unread, which the
        // runner's judgment puts before a skip: a replay that could not
        // follow its record is judged by how its body ended, so one skipped
        // by a caught `assume` prints as a skipped case does.
        let end = match told {
            None => case::BodyEnd::Unknown,
            Some(_) if marks.skipped || marks.too_large => case::BodyEnd::Skipped,
            Some(true) => case::BodyEnd::Failed,
            Some(false) => case::BodyEnd::Returned,
        };
        let bits = [
            (marks.skipped || marks.too_large, status::SKIPPED),
            (marks.overrun || world.overrun, status::OVERRUN),
            (marks.too_large, status::TOO_LARGE),
            (unread || world.unread, status::UNREAD),
            (world.ending.is_some(), status::ENDED),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |bits, (_, bit)| bits | bit);
        let Case {
            record,
            spans,
            labels,
            lines,
            values,
            backtrace,
            outer_seed,
            sched,
            ..
        } = case;
        // D-2053: an ending keeps the backtrace of its own panic only, and
        // one without a panic keeps none.
        let backtrace = match world.backtrace {
            EndBacktrace::Kept => backtrace,
            EndBacktrace::Ending(own) => own,
        };
        state.last = Some(Ended {
            record,
            world: world.record,
            world_lines: world.lines,
            ending: world.ending,
            spans,
            labels,
            lines,
            values,
            backtrace,
        });
        ((outer_seed, sched), bits, end)
    };
    let (outer_seed, sched) = case;
    if let Some(seed) = outer_seed {
        me.replace_seed(seed);
    }
    sched.body_ended(end);
    // The finish (D-2051), with no lock held; the case's output goes with
    // its group there (D-1962).
    case_hooks::closing(me, &sched);
    me.conc.property.inner.lock().case = None;
    bits
}

/// Reads the last case of the fiber's run with `f`; nothing when no case
/// has ended since the last began. Only the runner reads it: on a member
/// it is a broken invariant of std.
fn with_last<R: Default>(me: &ExecCtx, kernel: &str, f: impl FnOnce(&mut Ended) -> R) -> R {
    let run = runner_run(me, kernel);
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

/// `sys_run_world`: the world choices of the last case, as recorded
/// (D-2047).
pub(crate) fn last_world(me: &ExecCtx) -> Vec<i64> {
    with_last(me, "property::sys_run_world", |last| last.world.clone())
}

/// `sys_run_world_lines`: the world lines of the case that ended last, each
/// ending in a newline, empty unless it rendered (D-2029).
pub(crate) fn last_world_lines(me: &ExecCtx) -> String {
    with_last(me, "property::sys_run_world_lines", |last| {
        last.world_lines.clone()
    })
}

/// `sys_run_ending`: the text of the ending of the case that ended last
/// (D-2049), empty when it had none.
pub(crate) fn last_ending(me: &ExecCtx) -> String {
    with_last(me, "property::sys_run_ending", |last| {
        last.ending.clone().unwrap_or_default()
    })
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
/// `token`, whose target byte is `target` ([`target_code`]), and the
/// debug text of the values the last case, the reported run, drew: a new
/// entry when `replaces` is -1, else the one that replaces entry
/// `replaces` (D-1973, D-2047). Nothing without a session, though a
/// target code that is none of the three is fatal also then.
pub(crate) fn session_record(me: &ExecCtx, number: i64, token: String, replaces: i64, target: i64) {
    const KERNEL: &str = "property::sys_session_record";
    let target = match target {
        target_code::NONE => None,
        target_code::NATIVE => Some(RecordedTarget::Native),
        target_code::JS => Some(RecordedTarget::Js),
        _ => fatal(format_args!("`{KERNEL}` got the target {target}")),
    };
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
        target,
    });
}

// ---------------------------------------------------------------------
// Hooks

/// Whether a panic that starts on the fiber may keep its backtrace
/// (D-1979): the fiber holds a run, at one load. `record::start_panic`
/// asks it before it copies a report's backtrace, so a fiber outside any
/// property copies nothing.
#[inline]
pub(crate) fn keeps_backtrace(me: &ExecCtx) -> bool {
    me.conc.property.holds()
}

/// Keeps `backtrace`, the backtrace of a panic that just started on the
/// fiber with `message` at `location`, in its open case (D-1979):
/// `record::start_panic` calls it only for a report that has one (with
/// `CHEBY_BACKTRACE=1`) and only when [`keeps_backtrace`] said yes, after
/// the record's lock is released.
///
/// Until the case has an ending, only a panic of the body's fiber is kept
/// (D-2053). After an uncontrolled panic (D-1997), [`mark`] drops what the
/// case kept before, so the first backtrace after the ending, that of the
/// panic the mark raises, is kept. A detached fiber's panic that ends the
/// case (D-2028) carries its own backtrace in its ending, which the report
/// shows in place of the kept one (D-2053, D-2077). After any other ending
/// nothing more is kept.
///
/// The case keeps the backtrace cut at its scope ([`cut_at_case_scope`],
/// D-1999, D-2009), so the report shows the body's frames only.
///
/// Machines (D-2199, refines D-2053): until the case has an ending, a panic
/// of a list's fiber, a fiber spawned into a scope that
/// `property::run_parallel` opened and named, keeps its backtrace, cut as
/// a member's is, without a machine's frames ([`cut_list_frames`],
/// D-2208), under its message and location. A raise ([`RAISE_LINE`]) of a
/// panic with the same message and location takes that backtrace in place
/// of its own. That is how
/// `run_parallel` passes a list's panic on: the list's panic fails the
/// named scope, `fiber::scope` returns it once the scope has closed, and
/// `fiber::raise` raises it again (D-1097). So the rule needs neither the
/// scope nor its opener: it holds when the opener is the body's fiber, and
/// when it is itself a list's fiber, a `run_parallel` inside `perform`,
/// whose raise is then kept in turn for the outer opener's. A panic that is
/// not a raise keeps its own backtrace. A case that renders nothing names
/// its scopes too, so the rule holds in every case.
#[cold]
#[inline(never)]
pub(crate) fn keep_backtrace(me: &ExecCtx, backtrace: Box<str>, message: &str, location: &str) {
    let Some((run, member_of)) = me.conc.property.held() else {
        return;
    };
    // D-2199: whether `me` is a list's fiber. Read before the run's lock:
    // the scope lists are leaf locks.
    let listed = spawned_by_run_parallel(me);
    let mut state = run.state.lock();
    let Some(case) = state.open(member_of) else {
        return;
    };
    if let Some(keeps) = case.sched.ending_keeps_backtrace() {
        if keeps && case.backtrace.is_none() {
            let cut = cut_at_case_scope(&backtrace).map_or(backtrace, Box::from);
            case.backtrace = Some(cut);
        }
        return;
    }
    if member_of.is_some() && !listed {
        // D-2053: another member's panic is not the case's.
        return;
    }
    let list = if raised(&backtrace) {
        case.list_backtrace(message, location)
    } else {
        None
    };
    let kept = match list {
        Some(list) => list,
        None if member_of.is_none() => cut_at_case_scope(&backtrace).map_or(backtrace, Box::from),
        None => cut_list_frames(&backtrace),
    };
    if member_of.is_none() {
        case.backtrace = Some(kept);
    } else {
        case.keep_list_panic(message, location, kept);
    }
}

/// The first line under the heading of the backtrace of a panic that
/// `fiber::raise` raised (D-1039, `fiber_ops::raise`): a line with no
/// location, for the kernel's frame.
const RAISE_LINE: &str = "  in std::fiber::raise";

/// Whether `backtrace` is that of a raise ([`RAISE_LINE`]).
fn raised(backtrace: &str) -> bool {
    backtrace.lines().nth(1) == Some(RAISE_LINE)
}

/// Whether `me` was spawned into a scope that `property::run_parallel`
/// named (D-2198), a list's fiber: a name that is its opener's only
/// ([`case_hooks::name_scope`]).
fn spawned_by_run_parallel(me: &ExecCtx) -> bool {
    me.conc
        .spawn_scope()
        .is_some_and(|scope| scope.name().is_some_and(|name| name.opener_only))
}

/// The function of `std/property.cheby` that opens a case's scope: the
/// frame where the kept backtrace is cut (D-1999, D-2009). A std function
/// has no location, so its line is `  in std::property::run_body`.
pub(crate) const CASE_SCOPE_OPENER: &str = "std::property::run_body";

/// The line under the heading of the kept backtrace of a list's fiber of
/// `run_parallel` that the cut left without a frame (D-2208): `perform`
/// called a kernel that panicked in tail position, so the innermost frame
/// is `std::property`'s, which no report shows (D-1999).
pub(crate) const PERFORM_TAIL_CALLED: &str = "  <no frames: tail calls replaced perform's frames>";

/// The functions of `std/property.cheby` that run a machine's steps
/// around `perform` and `expect` (D-2208, D-2211): their frames, those of
/// their closures included, lie between the frames of `perform` or
/// `expect` and the frame of the code that called the machine, and no
/// kept backtrace shows them (D-1999). They cover `expect` under
/// `run_sequential`, while `run_parallel` draws its lists, and in its
/// search for an order. A panic of the comparison by `==` is raised in
/// runtime code and has no frames to cut (D-2211). A test checks that each
/// is a function of that file.
const MACHINE_FUNCTIONS: [&str; 15] = [
    "run_sequential_at",
    "run_parallel_at",
    "after_prefix",
    "commands_run",
    "steps_drawn",
    "steps_after",
    "acted",
    "performed",
    "list_run",
    "list_ran",
    "lists_drawn",
    "list_drawn",
    "linearizable",
    "next_of",
    "goes_next",
];

/// Whether a frame's function is one of [`MACHINE_FUNCTIONS`] or a
/// closure inside one.
fn runs_a_machine(function: &str) -> bool {
    function
        .strip_prefix(RUNNER_MODULES[0])
        .and_then(|rest| rest.split([':', ' ']).next())
        .is_some_and(|name| MACHINE_FUNCTIONS.contains(&name))
}

/// `lines`, the lines of a backtrace, without the frames of a machine
/// of `std::property` and the `(repeated …)` lines under them (D-2208).
fn without_machine_frames<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut kept = Vec::with_capacity(lines.len());
    let mut dropped = false;
    for &line in lines {
        if line.starts_with("  (repeated ") && dropped {
            continue;
        }
        dropped = frame_function(line).is_some_and(runs_a_machine);
        if !dropped {
            kept.push(line);
        }
    }
    kept
}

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
/// `std::fiber` inward of it up to the first frame of other code, each with
/// its `(repeated …)` line, and so do the frames of a machine of
/// `std::property` between the frames of `perform` or `expect` and those
/// of the code that called it ([`MACHINE_FUNCTIONS`], D-2208, D-2211).
/// So a panic in the body keeps the body's frames and those it called,
/// and one raised while `for_all` draws, in a function given to a
/// generator, keeps that function's frames and those of `std::gen`.
/// When every frame inward of the opener is the runner's, as
/// for a body that raises a caught panic again with `fiber::raise` in tail
/// position, the innermost one stays (`in std::fiber::raise`), so that
/// report keeps a frame (refines D-2009), unless it is a frame of
/// `std::property`: a body whose last call panics in a kernel leaves the
/// runner's closure that called it innermost (`for_all_at::{fn#0}`), and no
/// function of `std::property` is shown (D-1999). When the cut leaves no
/// frame, the heading is followed by [`TAIL_CALLED`], so the report says
/// why it shows none (D-2020). `None` when no line names the opener, as for
/// the no-frames line of a panic raised in runtime code
/// ([`crate::backtrace`]) or a walk capped before the case's scope, inside
/// the body: the text is then kept as it is, with the walk's last lines and
/// their count.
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
    // D-2208: a machine's frames go from between `perform`'s and those of
    // the code that called it.
    for line in without_machine_frames(lines.get(..keep).unwrap_or_default()) {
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

/// `backtrace`, the text of [`crate::backtrace`] for a panic raised on a
/// detached member of a case, cut for the case's report (D-2053, D-2009's
/// second part): its walk has no frame of the case's scope, so only the
/// outer frames of `std::property`, `std::random` and `std::fiber` go, up
/// to the first frame of other code, each with its `(repeated …)` line.
/// The walk's last line, `<called from outside Cheby code>`, stays, as
/// D-669's print of a detached panic shows it. A walk that ends in a cap,
/// or with no frame of other code, is kept whole. The frames of a machine
/// of `std::property` go from the rest (D-2208).
pub(crate) fn cut_outer_runner_frames(backtrace: &str) -> Box<str> {
    outer_runner_cut(backtrace).map_or_else(|| Box::from(backtrace), String::into_boxed_str)
}

/// The backtrace of a panic on a list's fiber of `run_parallel`, cut as
/// a member's ([`cut_outer_runner_frames`], D-2199) without a machine's
/// frames (D-2208). A walk with nothing but the runner's frames keeps its
/// innermost frame, with the walk's last line, when that frame is not
/// `std::property`'s, as for a `fiber::raise` in `perform`'s tail
/// position of a panic caught from a fiber that `perform` spawned, which
/// the case kept no backtrace of (D-2053, D-2213), and is otherwise, as when
/// `perform` called a kernel that panicked in tail position, the heading
/// and [`PERFORM_TAIL_CALLED`] (D-2208).
pub(crate) fn cut_list_frames(backtrace: &str) -> Box<str> {
    if let Some(cut) = outer_runner_cut(backtrace) {
        return cut.into_boxed_str();
    }
    let lines: Vec<&str> = backtrace.lines().collect();
    let (Some(&heading), Some(&innermost)) = (lines.first(), lines.get(1)) else {
        return Box::from(backtrace);
    };
    let only_runner = lines.iter().skip(1).all(|&line| {
        frame_function(line).is_some_and(runs_the_case)
            || line.starts_with("  (repeated ")
            || line == crate::backtrace::OUTSIDE
    });
    if !only_runner || frame_function(innermost).is_none() {
        return Box::from(backtrace);
    }
    let shown = frame_function(innermost).is_some_and(|f| !f.starts_with(RUNNER_MODULES[0]));
    let text = if shown {
        let end = lines
            .last()
            .filter(|&&line| line == crate::backtrace::OUTSIDE)
            .map_or_else(String::new, |line| format!("{line}\n"));
        format!("{heading}\n{innermost}\n{end}")
    } else {
        format!("{heading}\n{PERFORM_TAIL_CALLED}\n")
    };
    text.into_boxed_str()
}

/// The backtrace that a detached fiber's panic that ends its case keeps
/// (D-2053, D-2077), cut as a member's ([`cut_outer_runner_frames`]); a
/// raise ([`RAISE_LINE`]) of a panic with the message and location of
/// one that a list's fiber of `run_parallel` ended with takes that
/// list's backtrace, as the body's raise does ([`keep_backtrace`], D-2209,
/// D-2210). Only `case::detached_panicked`, case code (D-2092), calls it,
/// before it takes the case's lock: the run's lock comes first.
pub(crate) fn detached_backtrace(
    me: &ExecCtx,
    backtrace: &str,
    message: &str,
    location: &str,
) -> Box<str> {
    let listed = raised(backtrace)
        .then(|| me.conc.property.held())
        .flatten()
        .and_then(|(run, member_of)| {
            let mut state = run.state.lock();
            state
                .open(member_of)
                .and_then(|case| case.list_backtrace(message, location))
        });
    listed.unwrap_or_else(|| cut_outer_runner_frames(backtrace))
}

/// [`cut_outer_runner_frames`]'s cut: `None` for a walk that ends in a
/// cap or with no frame of other code, which is kept whole.
fn outer_runner_cut(backtrace: &str) -> Option<String> {
    let lines: Vec<&str> = backtrace.lines().collect();
    let (frames_end, end_line) = match lines.last() {
        Some(&last) if last == crate::backtrace::OUTSIDE => {
            (lines.len().saturating_sub(1), Some(last))
        }
        Some(&last) if frame_function(last).is_some() || last.starts_with("  (repeated ") => {
            (lines.len(), None)
        }
        Some(_) | None => return None,
    };
    let mut keep = frames_end;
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
    // Nothing but the runner's frames.
    if keep <= 1 {
        return None;
    }
    let mut cut = String::with_capacity(backtrace.len());
    // D-2208: a machine's frames go, also when nothing outward is cut.
    let kept = without_machine_frames(lines.get(..keep).unwrap_or_default());
    for line in kept.iter().chain(&end_line) {
        cut.push_str(line);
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
    let (case, drawing) = me
        .conc
        .property
        .held()
        .map_or((false, false), |(run, member_of)| {
            let mut state = run.state.lock();
            (state.open(member_of).is_some(), state.drawing)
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
///   unwinding passed through that case, which ends from outside its body
///   ([`end_case_from_outside`]: its hash seed back, its case finished).
///   When the body unwound
///   and the scope opened inside the open case, the close is the end of
///   the body's panic or the catch of it, which decides an ending that
///   came meanwhile (D-2070, [`unwound_close_in_case`]).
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
    let Some((run, member_of)) = me.conc.property.held() else {
        return;
    };
    if let Some(id) = member_of {
        restore_member(me, &run, id, saved, serial);
        return;
    }
    if saved >> 2 != serial {
        if cfg!(debug_assertions) && returned {
            fatal(format_args!(
                "a scope's body returned while a property that started in it still runs"
            ));
        }
        close_run(me, &run);
        return;
    }
    let (passed_a_case, unwound_in_case) = {
        let mut state = run.state.lock();
        if saved & 1 == 0 {
            end_own_draw(me, &mut state, None);
        }
        let open = state.case.as_ref().map(|case| case.sched.clone());
        let opened_inside = saved & 2 != 0;
        (
            !returned && !opened_inside && open.is_some(),
            open.filter(|_| !returned && opened_inside),
        )
    };
    if passed_a_case {
        end_case_from_outside(me);
    }
    if let Some(sched) = unwound_in_case {
        unwound_close_in_case(me, &run, &sched);
    }
}

/// An unwinding body's close of a scope it opened inside its case
/// (D-2070, D-2102): when the close catches the body's panic, an ending that
/// came while it unwound becomes the case's ending
/// ([`CaseSched::body_unwound_close`]). The backtrace the case kept, the
/// caught panic's, is dropped, as [`mark`] drops it, and the case's scope
/// is cancelled once the locks are released (D-2050).
#[cold]
#[inline(never)]
fn unwound_close_in_case(me: &ExecCtx, run: &PropertyRun, sched: &CaseRef) {
    if !sched.body_unwound_close(me) {
        return;
    }
    {
        let mut state = run.state.lock();
        if let Some(case) = state.open(None)
            && CaseRef::ptr_eq(&case.sched, sched)
        {
            case.backtrace = None;
        }
    }
    sched.cancel_after_ending();
}

/// [`restore_at_close`] on a member of case `member_of` (D-2040), which
/// never ends the run or the case: the case is the body's, opened outside
/// every scope of the member. While the member's own case is open, a draw
/// that started inside the scope and did not end is over, as on the body's
/// fiber; once it has ended, the run's draw flag is the next case's, and
/// the close leaves it. A scope opened before the member held the run,
/// which a member cannot have, only lets its reference go.
///
/// The draw flag is the run's, shared by every fiber of the case; the case
/// knows whose draw is open (D-2054), so a close ends only the closing
/// fiber's own draw.
fn restore_member(me: &ExecCtx, run: &PropertyRun, member_of: u64, saved: u64, serial: u64) {
    if saved >> 2 != serial {
        member_ends(me);
        return;
    }
    if saved & 1 == 0 {
        let mut state = run.state.lock();
        if state.open(Some(member_of)).is_some() {
            end_own_draw(me, &mut state, Some(member_of));
        }
    }
}

/// Ends the draw that `me` opened, at the close of a scope that the draw
/// started inside (D-1986, D-2054): a draw that another fiber of the case
/// opened stays open. Outside a case no draw runs.
fn end_own_draw(me: &ExecCtx, state: &mut RunState, member_of: Option<u64>) {
    let Some(case) = state.open(member_of) else {
        state.drawing = false;
        return;
    };
    let fiber = FiberRef::from_ctx(me);
    if !case.sched.draws(fiber) {
        return;
    }
    case.sched.set_drawer(None);
    state.drawing = false;
}

/// A member of a case lets its reference to the run go (D-2040): the
/// run, its case and the body's fiber are untouched. The member leaves
/// the case's list (`case::member_released`); its slot keeps the case's
/// object and the member flag until its control block goes, and its case
/// word stays.
fn member_ends(me: &ExecCtx) {
    let slot = &me.conc.property;
    let (run, case) = {
        let mut inner = slot.inner.lock();
        slot.serial.store(0, Ordering::Relaxed);
        (inner.run.take(), inner.case.clone())
    };
    // D-2054: a draw the member left open, because a generator panicked on
    // it or it was cancelled inside the draw, ends with it, while its own
    // case is open; once that case has ended the flag is the next case's.
    if let (Some(run), Some(case)) = (&run, &case) {
        let mut state = run.state.lock();
        if state.open(Some(case.id())).is_some() {
            end_own_draw(me, &mut state, Some(case.id()));
        }
    }
    drop(run);
    if let Some(case) = case {
        case_hooks::member_released(me, &case);
    }
}

/// Ends a run left on a fiber whose base frame ends (D-1985, D-1986): a
/// fiber cancelled by its owner inside a property,
/// a root that unwound past one. Called beside `context::release`, while
/// the fiber is current. On a member of a case, only its reference to the
/// run goes (D-2040). One load when the fiber holds no run.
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
    match me.conc.property.held() {
        Some((_, Some(_))) => member_ends(me),
        Some((run, None)) => close_run(me, &run),
        None => {}
    }
}

/// Whether `context::enter` of a context with no stream must push a stream
/// derived from the fiber's (D-1814, D-1961): the fiber runs in a case,
/// the body's fiber or a member (D-2038). One load of its case word.
#[inline]
pub(crate) fn derives_stream(me: &ExecCtx) -> bool {
    me.sched.case() != 0
}

/// What a case did that its host does not control (D-1969, D-2036, D-2215):
/// each is a panic of the case and its ending (D-2049), the kind of the
/// `Uncontrolled` ending. All three hold on the thread backend only, until
/// M6, since a runtime controls spawns and timers and gives a case its
/// simulated network (D-2036, D-2071, D-2215).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uncontrolled {
    /// On the thread backend: `fiber::spawn`, `fiber::spawn_with_stack`
    /// and `fiber::spawn_detached`.
    Fiber,
    /// On the thread backend: `time::sleep` and `time::sleep_until` of a
    /// span above zero, `fiber::timeout` and a `select` with a timer arm,
    /// also when the span never ends and nothing is armed (D-1058).
    Timer,
    /// On the thread backend: `net::listen`, `net::connect` and the TLS
    /// connect (D-2215).
    Socket,
}

impl Uncontrolled {
    /// The message of the panic (D-1969, D-2071, D-2215).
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
/// the case fails, is shrunk and is reported. The panic is the case's
/// ending first (D-2049), so the case fails with it even when a scope of
/// its body catches it; a case with an ending keeps its first (D-1997). A kernel calls it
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

/// Ends the open case of the fiber's run with `what`'s panic (D-1997,
/// D-2049), unless it has an ending already or its body unwinds from a
/// panic of its own (D-2070), and drops the backtrace it kept, so the one
/// it keeps next is that of `what`'s panic ([`keep_backtrace`]). The
/// case then drains: its scope is cancelled once the run's lock is
/// released (D-2050), so a scope of the body that catches the panic does
/// not save the case. Whether a case is open.
fn mark(me: &ExecCtx, what: Uncontrolled) -> bool {
    let Some((run, member_of)) = me.conc.property.held() else {
        return false;
    };
    let ended = {
        let mut state = run.state.lock();
        let Some(case) = state.open(member_of) else {
            return false;
        };
        let ended = case.sched.end_uncontrolled(what);
        if ended {
            case.backtrace = None;
        }
        ended.then(|| case.sched.clone())
    };
    if let Some(sched) = ended {
        sched.cancel_after_ending();
    }
    true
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
fn all() -> [Entry; 32] {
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
            &["i64", "Word", "Word", "u64", "i64"],
            "()",
        ),
        (
            "cheby_property_sys_case_enter",
            cheby_property_sys_case_enter as *const u8,
            &[],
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
            &["bool"],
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
            "cheby_property_sys_run_world",
            cheby_property_sys_run_world as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_run_world_lines",
            cheby_property_sys_run_world_lines as *const u8,
            &[],
            "Word",
        ),
        (
            "cheby_property_sys_run_ending",
            cheby_property_sys_run_ending as *const u8,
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
            &["i64", "Word", "i64", "i64"],
            "()",
        ),
        (
            "cheby_property_sys_case_tick",
            cheby_property_sys_case_tick as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_case_fiber",
            cheby_property_sys_case_fiber as *const u8,
            &[],
            "i64",
        ),
        (
            "cheby_property_sys_case_name_scope",
            cheby_property_sys_case_name_scope as *const u8,
            &["Word", "i64", "i64"],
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
pub(crate) const CONTEXT_KERNELS: [&str; 32] = [
    "cheby_property_sys_property_start",
    "cheby_property_sys_property_end",
    "cheby_property_sys_session_seed",
    "cheby_property_sys_session_cases",
    "cheby_property_sys_session_name",
    "cheby_property_sys_case_begin",
    "cheby_property_sys_case_enter",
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
    "cheby_property_sys_run_world",
    "cheby_property_sys_run_world_lines",
    "cheby_property_sys_run_ending",
    "cheby_property_sys_run_spans",
    "cheby_property_sys_session_entries",
    "cheby_property_sys_session_verdict",
    "cheby_property_sys_session_record",
    "cheby_property_sys_case_tick",
    "cheby_property_sys_case_fiber",
    "cheby_property_sys_case_name_scope",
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

/// The `Int`s of a borrowed `List<Int>`.
///
/// # Safety
///
/// `list` is a live `List<Int>`, borrowed.
unsafe fn int_list(list: Word) -> Vec<i64> {
    // SAFETY: forwarded from the caller.
    unsafe { list::iter(list) }
        // SAFETY: each element is an `Int`.
        .map(|choice| unsafe { values::word_to_i64(choice) })
        .collect()
}

/// `property::sys_case_begin`, private: opens a case of the calling
/// fiber's property in mode `mode` (0 generate, 1 lenient, 2 strict),
/// with the drawn record `prefix` and the world choices `world` copied
/// in and the fresh-stream state `stream`. `flags` has bit 1 when its
/// draws render their lines, 2 when it writes to the test's capture rather
/// than to one of its own, 4 when timers race and 8 when the network
/// draws its faults (D-1962, D-1963, D-1986, D-2038, D-2045, D-2220).
///
/// # Safety
///
/// `ctx` is the running fiber's context, and `prefix` and `world` are
/// live `List<Int>`s, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_begin(
    ctx: *mut ExecCtx,
    mode: i64,
    prefix: Word,
    world: Word,
    stream: u64,
    flags: i64,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let mode = Mode::from_code(mode).unwrap_or_else(|| {
            fatal(format_args!(
                "`property::sys_case_begin` got the mode {mode}"
            ))
        });
        let flags = CaseFlags::from_bits(flags).unwrap_or_else(|| {
            fatal(format_args!(
                "`property::sys_case_begin` got the flags {flags}"
            ))
        });
        // SAFETY: live lists of `Int`s, borrowed.
        let (prefix, world) = unsafe { (int_list(prefix), int_list(world)) };
        begin_case(me, mode, prefix, world, stream, flags);
    });
}

/// `property::sys_case_enter`, private: the first call in the body of
/// the runner's `fiber::scope` around a case's body, which it records as
/// the case's scope (D-2039).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_enter(ctx: *mut ExecCtx) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        enter_case(me);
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

/// `property::sys_case_tick`, private: the open case's count, one more
/// than at its last reading, from 1 in each case and shared by its members
/// (D-2203).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_tick(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        tick(me)
    })
}

/// `property::sys_case_fiber`, private: the calling fiber's number in the
/// open case's lines, 1 for the body's fiber (D-2196).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_fiber(ctx: *mut ExecCtx) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        fiber_number(me)
    })
}

/// `property::sys_case_name_scope`, private: names the calling fiber's
/// innermost open scope `property::run_parallel` at
/// `path`:`line`:`column`, the place of the user's call, for that fiber
/// alone, in a case (D-2198).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `path` a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_name_scope(
    ctx: *mut ExecCtx,
    path: Word,
    line: i64,
    column: i64,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let path = unsafe { text_argument(path, "property::sys_case_name_scope") };
        name_run_parallel(me, format!("{path}:{line}:{column}"));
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

/// `property::sys_case_end`, private: ends the open case, whose body
/// `failed` when it returned `Err`, failed or panicked (D-2090), and
/// returns its [`status`] bits (D-1986).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_case_end(
    ctx: *mut ExecCtx,
    failed: bool,
) -> i64 {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        end_case_as(me, failed)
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

/// `property::sys_run_world`, private: the world choices of the case
/// that ended last, as recorded, owned (D-2047).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_world(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let world = last_world(me);
        list::from_iter(world.into_iter().map(values::int_word))
    })
}

/// `property::sys_run_world_lines`, private: the world lines of the case
/// that ended last, each ending in a newline, empty unless it rendered,
/// owned (D-2029).
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_world_lines(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let lines = last_world_lines(me);
        values::string(&lines)
    })
}

/// `property::sys_run_ending`, private: the text of the ending of the
/// case that ended last (D-2049), for a case whose `sys_case_end` set
/// [`status::ENDED`]; empty otherwise, owned.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_property_sys_run_ending(ctx: *mut ExecCtx) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        let ending = last_ending(me);
        values::string(&ending)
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
/// property `number` with `token`, whose target byte is `target` (0 none,
/// 1 native, 2 js), and the draw text of the case that ended last, as a
/// new entry when `replaces` is -1, else as the one that replaces entry
/// `replaces` (D-1973, D-2047, D-2062).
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
    target: i64,
) {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: as above.
        let token = unsafe { text_argument(token, "property::sys_session_record") };
        session_record(me, number, token, replaces, target);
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

/// What the tests read of the fiber's case (D-2038): `None` when its slot
/// holds none.
#[cfg(test)]
pub(crate) fn case_seen(me: &ExecCtx) -> Option<case::Seen> {
    let case = me.conc.property.inner.lock().case.clone();
    case.map(|case| case.seen())
}

/// The object of the fiber's case as its slot holds it, for the tests
/// that read it after the case ends.
#[cfg(test)]
pub(crate) fn case_ref(me: &ExecCtx) -> Option<CaseRef> {
    me.conc.property.inner.lock().case.clone()
}

/// The id of the fiber's case as its slot holds it, 0 for none.
#[cfg(test)]
pub(crate) fn case_id(me: &ExecCtx) -> u64 {
    me.conc
        .property
        .inner
        .lock()
        .case
        .as_ref()
        .map_or(0, |case| case.id())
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
