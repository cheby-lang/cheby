//! The object of a controlled case (D-2038), one per case of a property:
//! made when the case begins (`property::begin`), held by the run's open
//! case, by the property slot of every fiber of the case
//! (`crate::property::PropertySlot`) and by the case object slot of each
//! fiber's control block (`FiberSched::case_ref`), and dropped with the
//! last of them.
//!
//! - **The id** comes from [`NEXT_CASE`], which starts at 1 and is never
//!   reused. It is the value of the case word of every fiber of the case
//!   (`FiberSched::case`, D-2038), the one load that every test of
//!   whether code runs inside a case reads.
//! - **The members** (D-2040) in spawn order: member 1 is the fiber that
//!   runs the body, then 2, 3, … in the order the case's fibers spawned
//!   them, numbers that the report's world lines use (D-2029). A fiber
//!   spawned by a member joins in `sched::create_fiber`
//!   (`crate::property::join_case`), before it is queued, and leaves when
//!   its worker retires it ([`retiring`]); the body's fiber leaves when
//!   the case closes ([`closing`]).
//! - **The acting member and the mode** (D-2041): below.
//! - **The world** that `sys_case_begin` gave: the mode, the prefix of
//!   world choices to replay, the stream that seeds the walk, whether the
//!   case renders and whether timers race (D-2037, D-2045, D-2046), and
//!   what the case makes of it: the cursor, the record, the walk's state,
//!   the count of decisions and the world lines (D-2029, D-2047).
//! - **The first ending** (D-2049): a deadlock, the limit, an exit, a
//!   detached fiber's panic or an uncontrolled panic. With it the case
//!   drains (D-2050): its world is frozen, its scope cancelled, and its
//!   fibers act in order with nothing recorded or counted. Later steps add the
//!   temporary parent (IO).
//! - **The time** (D-1836): the case's clock and timer heap
//!   ([`CaseTime`]), below.
//! - **The network** (D-1842, D-2222): the case's simulated network
//!   ([`net::CaseNet`]), its listeners with their backlogs and waits, its
//!   connections and the counter of its ports, in the child module `net`,
//!   reached from `std::net`'s kernels only through the table's
//!   `net_listen` and `net_connect` and through the trait objects they
//!   make (`crate::net::CaseListener`, `crate::net::CaseConnection`). The
//!   finish takes its names out after the timers.
//! - **The group** (D-2040): the body's fiber swaps its test's group for
//!   one of the case's when the case opens ([`opened`]), which every fiber
//!   of the case inherits: it holds the case's detached fibers, carries
//!   the case's capture (D-1962) and shares the test's property home
//!   (D-1964).
//! - **The draw flag** (D-2054): the fiber whose draw is open, so that a
//!   decision inside a draw has that fiber as its only candidate.
//! - **The external waits** (D-2044, D-1971, D-2065): the members that
//!   wait on the system, an IO wait (`sched/io.rs`) or the lock of a
//!   handle whose holder is outside the case (`sched/turn.rs`).
//! - **The open-case token** (D-2052): one pending count in the domain's
//!   `DomainCounts`, taken when the case opens and released once when it
//!   closes, so the monitor never judges a domain with an open case.
//! - **The case's scope** (D-2039): the runner's `fiber::scope` around the
//!   body, which `sys_case_enter` records as the first call of its body.
//!
//! # Linked only where it is used (D-2092)
//!
//! Nothing outside this module and `timer/case_time.rs` calls into them
//! directly: the scheduler's paths, the kernels of other modules and the
//! run's hooks in `crate::property` go through the table [`HOOKS`], which
//! [`CaseSched::begin`] installs (`sched/case_hooks.rs`), and so does the
//! drop of a case object. An executable that never begins a case, one that
//! does not use `std::property`, therefore links none of this code. The
//! functions the table names take the case object their caller already
//! holds and are private to this module, so a call that bypasses the
//! table does not compile; the case code calls the rest of the runtime
//! directly.
//!
//! [`opened`] and [`closing`] are the run's two hooks into the case: the
//! first sets the body's case word and group when the case begins, the
//! second is the case's finish (D-2051), on every way out of it: the case
//! drains, its detached fibers are cancelled, the body's fiber waits for
//! every member to leave, with a fallback for those that cannot, and then
//! clears the words and swaps the group back.
//!
//! # Taking turns (D-2041, D-2042, D-2044, D-1841)
//!
//! Exactly one member acts at a time. Every other member is held ready
//! (runnable, in no queue), in flight (made or woken, not yet in
//! `Shared::schedule`), waiting, or, for the acting one, waiting inside its
//! turn on a blocking job.
//!
//! # Decisions (D-2037, D-2041, D-2044, D-2046, D-2047)
//!
//! A kernel's entry decides ([`case_hooks::decide_here`],
//! [`case_hooks::decide_yield`], [`decide_arm`]), and so does the pick when
//! the acting member waits or ends. Every decision counts toward
//! [`MAX_DECISIONS`], and only one with two candidates or more records a
//! choice: a generated case walks, a replay reads its prefix (0 past its
//! end). While the case drains, every decision takes the first candidate
//! and counts nothing. A pick that finds no candidate in a controlled case
//! with no wait on the system judges a deadlock (D-1838, D-2049), and the
//! case's scope is then cancelled with no lock held. A pick that records an
//! ending, that deadlock or the limit, places nobody until the cancellation
//! has run, and then gives the turn to the first held member in spawn order
//! (D-2050). A case whose scope is being cancelled from outside drains with
//! no ending (D-2058): every decision reads the scope's state first, with
//! no case lock held, and the first that finds it failing cancels the bases
//! of the case's detached fibers, as an ending's drain does (D-2050). The
//! walk of the cancellation cancels them too, once it has marked the case's
//! scope (`ScopeState::case_scope_cancelled`), so a detached member that
//! loops with no decision point stops at its next entry check. The finish
//! reads the scope's state too, before it lets the scope go ([`closing`]),
//! for a body that unwinds from the cancellation with no decision on the
//! way. A detached fiber's panic while the case drains so, or during the
//! finish of a case whose body returned, with no ending, is printed as
//! outside a case, to the test's capture, which `cheby test` keeps, and not
//! to the case's own ([`detached_panicked`], D-2078, D-2084).
//!
//! The choice of a select's arm, and the choice among timer arms that share
//! the earliest deadline, is recorded like a decision's but counts nothing
//! of its own: the select's entry counted its one decision ([`decide_arm`],
//! D-2075). So are the world choices of the case's network, a read's size
//! and a write's piece count, and under `with_network_faults` a refusal, a
//! reset and a piece's delay: the kernel's entry counted the decision
//! ([`CaseSched::network_choice`], [`CaseSched::fault_choice`], D-2220,
//! D-2224).
//!
//! - **The intercept** ([`held_by_case`]): `Shared::schedule`, the one
//!   funnel that makes a fiber runnable, asks the case first when the
//!   fiber's word is set. The acting member is placed as before; in an
//!   idle case the woken member becomes the acting one, with no choice;
//!   any other member is held.
//! - **A park** passes the turn on the worker, after the switch, in three
//!   phases: [`parking`] before the `PARKING -> PARKED` exchange marks
//!   the member waiting and picks nothing; the exchange; [`parked`] after
//!   it picks the next member, through the case object only, and only when
//!   nothing moved the turn since the first phase. A waker that found the
//!   fiber `PARKED` in between may already have made it act again: the
//!   turn's epoch says so. On `PARKING_WOKEN` the worker requeues the
//!   fiber through the intercept, which makes it act again.
//! - **A hand-over** ([`AfterSwitch::HandOver`], [`handed_over`]): a
//!   decision that picks another member while the acting one stays
//!   runnable; the worker holds the yielding fiber and places the chosen
//!   one after the switch.
//! - **An exit** ([`retiring`]): the worker takes the member out of the
//!   list under the case's lock before it drops the control block, and
//!   picks the next member.
//! - A plain `AfterSwitch::Requeue`, such as the entry check's yield,
//!   keeps the turn.
//! - **A wait for a handle's lock** (`sched/turn.rs`, D-2065, D-2074) is
//!   an ordinary wait, whose park passes the turn on. It records no wait
//!   site, so a deadlock's lines never name it, but it publishes a switch
//!   site ([`SwitchSite`]): the operation of the kernel's decision and the
//!   place of the user's call, which the pick's world line names. A wait on
//!   the system, on the poller (`sched/io.rs`), publishes one too, so the
//!   line of the decision after a firing that wakes it has a place (D-2079).
//! - **In-turn waits** (D-1841): a member that waits on a blocking-pool job
//!   or runs one inline marks itself ([`InTurnWait`]) before it parks; its
//!   park then passes nothing. The worker never reads the pool's blocking
//!   flag for this, since the pool clears it right before its wake.
//! - **Placing a chosen member**: a held one through `Shared::place_runnable`
//!   with `Where::Next` (a pinned one through its worker's targeted queue,
//!   D-687); one still in flight is placed when it reaches the intercept.
//!   No member is ever in two queues.
//! - **Dissolved**: when the finish finds that the members left cannot end,
//!   blocked in a system call or in a wait that the case's cancellation did
//!   not break, the case holds them no more and places those it held (the
//!   fallback of D-2051, [`wait_for_members`]), which reads a held member as
//!   waiting behind the acting one.
//! - **A teardown while the case is open** (D-786): the case's detached
//!   fibers are in the case's group, not the test's, so a teardown of the
//!   test's group reaches them only through the body's fiber, whose finish
//!   cancels them and waits for them, and counts those it leaves behind on
//!   the test's group (`DetachedGroup::add_case_skipped`).
//!
//! # Time (D-1836, D-2031, D-2045, D-2069)
//!
//! A fiber of a case on a runtime arms its timers on the case's heap
//! ([`case_hooks::timed`]: `time::sleep`, a timed scope, a select's timer
//! arm), never on the runtime's, and reads the case's clock as the system
//! clock. The clock moves only when a timer fires, and timers fire only
//! when no member can act ([`CaseInner::idle_step`]): when a pick finds no
//! member to act in a controlled case with a timer pending, and no member
//! waits on the system, the case fires every timer at the earliest deadline
//! at once, in arming order. The turn stays [`RESERVED`] while the targets
//! run, with no lock held, so every member they wake is held. When the
//! firing woke two members or more, the one that acts next is a decision
//! among them in spawn order, recorded and counted, whose world line names
//! the wait of the member chosen ([`CaseInner::after_firing`], D-2079); one
//! member woken acts with no decision (D-2045). With no member held after a
//! firing, the case looks again.
//!
//! When a member waits on the system (D-1971, D-2065), the timer fires only
//! once its span, from the case's clock to its deadline, has also passed in
//! real time over the idles of the case since its clock last moved and
//! since the timer was armed, whichever came later (D-2031, D-2069,
//! D-2082): an idle before the arming is no part of the timer's span. The
//! case keeps that total ([`RealWait`]), and arms one real timer for the
//! rest of the span on the runtime's heap
//! (`Shared::arm_timer_internal`), carrying the turn's epoch of the idle
//! ([`RealTimer`]). A member woken from outside ends the idle: its time is
//! added to the total, and the real timer is cancelled. A real timer that
//! fires after a member acted again finds another epoch and fires nothing,
//! so the clock never moves while a member acts. A move of the clock starts
//! the count again. A deadlock (D-1838) is judged only with no timer
//! pending. While the case drains no timer fires (D-2050), and the finish
//! clears the case's timers and its real timer (D-2051).
//!
//! Under `with_timer_races` (D-2045), firing the earliest timers is also the
//! last candidate of every decision at a kernel's entry and of the pick
//! when the acting member waits or ends (D-2094), while a timer is armed:
//! after every fiber, the yielding one at `fiber::yield_now` too, so
//! choice 0 never fires a timer early. The firing is a recorded choice
//! that counts, it fires every timer at the earliest deadline as an idle's
//! does, with no lock held, and the same decision is then taken again
//! ([`CaseInner::race_firing`]). A
//! rendered case writes one line per timer fired, in arming order,
//! `  timer of <operation> fired early at <place>`, the place of the
//! decision (D-2029, D-2068): `<unknown location>` at the pick of a wait
//! with no site (D-2097), and `the end of fiber <n>` at the pick when the
//! acting fiber ends (D-2094), followed on the first such line by
//! ` (spawned at <place>)` when no earlier line named fiber `<n>`
//! (D-2101). The decision after an idle's firing (D-2079)
//! is no decision point and has no race candidate: the woken fiber's next
//! decision point offers one (D-2096). A decision inside a draw has no
//! race candidate either (D-2054).
//!
//! # Locks
//!
//! The network's lock ([`CaseSched::net`], D-2222) is taken after the
//! case's or alone, and before the time's: run, case, network, time. No
//! fiber is woken and no case lock is taken while it is held.
//!
//! The case's lock is taken after the run's (`run.state` in
//! `crate::property`) and after a scope's, never before either: a scope's
//! lock may be held while a member is woken, which takes the case's lock
//! in the intercept, so the case's scope sits behind a leaf lock of its
//! own and its state is read before the case's lock is taken. The run's
//! ends hold `run.state` only to take the case out, then call [`closing`]
//! with no lock held, and nothing that holds the case's lock takes
//! `run.state` or a scope's lock. The case's lock
//! is never held across a switch, nor while a property slot's lock or a
//! fiber's case object slot (a leaf lock) is taken, and no fiber is placed
//! while it is held. A fiber's lists of scopes, leaf locks, may be read
//! under it, for the name a function of std gave its decisions
//! ([`scope_name`], D-2085). Every access to another member's phase goes through
//! the member list under the case's lock, and a member leaves the list
//! under it before its control block is dropped.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::case_hooks::{self, CaseHooks, InTurnWait, Parking, SwitchSite, scope_name};
use super::deadlock::{self, DomainCounts};
use super::fiber::{self as fiber_state, AfterSwitch, begin_park, cancel_park, park};
use super::timer::case_time::{CaseTime, Firing, TimerSite};
use super::timer::{Span, TimerHandle, TimerTarget, span_nanos};
use super::wait::{WaitHeader, WaitState};
use super::{DetachedGroup, FiberRef, Shared, WaitOp, Where, current_worker, wake};
use crate::capture::Capture;
use crate::ctx::ExecCtx;
use crate::fiber_ops::cancel;
use crate::fiber_ops::scope::{ScopeName, ScopeState};
use crate::panic::{PanicReport, fatal};
use crate::property::{Mode, Uncontrolled};
use crate::unwind::guard::RecordKind;

mod net;

use self::net::CaseNet;

/// The decisions a case may take (D-1805, D-2037): the next one ends it
/// with [`Ending::Limit`].
pub(crate) const MAX_DECISIONS: u64 = 100_000;

/// The salt of the walk's generator (D-2046): mixed into the case's stream,
/// so the walk takes nothing from the drawn stream. Not promised (D-1808).
const WALK_SALT: u64 = 0x6A09_E667_F3BC_C908;

/// The first line of a case's deadlock ending (D-1838, D-2049).
const DEADLOCK_HEADER: &str = "all fibers are blocked\n";

/// The text of a place that was not found (D-858).
const UNKNOWN_PLACE: &str = "<unknown location>";

/// The acting member's number while an ending that a pick recorded
/// cancels the case's scope (D-2050): no member has it, so the intercept
/// holds every member woken meanwhile, and once the cancellation has run
/// the turn goes to the first held member in spawn order
/// ([`CaseInner::resume`]).
const RESERVED: u32 = 0;

/// How long the finish of a case waits for its last member before it looks
/// whether the members left can still end (D-2051): the teardown's poll
/// (`sched/lifecycle.rs`, D-786), on the real clock.
const FINISH_POLL: Duration = Duration::from_millis(5);

/// The arm with which the finish's fallback timer settles the finish's
/// wait header, so that the woken finisher tells it from the last member's
/// leave (arm 0).
const FALLBACK_ARM: usize = 1;

/// The id of the next case: never 0, never reused (D-2038).
static NEXT_CASE: AtomicU64 = AtomicU64::new(1);

/// The table through which the rest of the runtime reaches the case code
/// (D-2092, `sched/case_hooks.rs`), installed by [`CaseSched::begin`]:
/// the only reference to these functions from outside this module and
/// `timer/case_time.rs`, so an executable that never begins a case links
/// none of them.
static HOOKS: CaseHooks = CaseHooks {
    release: drop::<Arc<CaseSched>>,
    release_weak: drop::<Weak<CaseSched>>,
    held_by_case,
    handed_over,
    parking,
    parked,
    retiring,
    in_turn_begin,
    in_turn_end,
    external_wait_began: CaseSched::external_wait_began,
    external_wait_ended: CaseSched::external_wait_ended,
    switch_site_begin,
    switch_site_end,
    decide: decide_cold,
    decide_arm,
    detached_panicked,
    name_scope,
    join: join_spawned,
    member_released,
    closing,
    arm_after: CaseSched::arm_after,
    arm_nanos: CaseSched::arm_nanos,
    arm_now: CaseSched::arm_now,
    wall: CaseSched::wall,
    monotonic: CaseSched::monotonic,
    cancel_detached: CaseSched::cancel_detached,
    end_by_exit: CaseSched::end_by_exit,
    end_uncontrolled: CaseSched::end_uncontrolled,
    cancel_after_ending: CaseSched::cancel_after_ending,
    ending_keeps_backtrace: CaseSched::ending_keeps_backtrace,
    world_end: CaseSched::world_end,
    body_ended: CaseSched::body_ended,
    body_unwound_close: CaseSched::body_unwound_close,
    net_listen: net::listen,
    net_connect: net::connect,
};

/// The case object, shared by the run and every fiber of the case, behind
/// a reference that drops through the table of D-2092.
pub(crate) use super::case_hooks::CaseRef;

/// One case (D-2038).
#[derive(Debug)]
pub(crate) struct CaseSched {
    /// Its id, the value of its fibers' case word.
    id: u64,
    /// Whether the case renders its draws, and so its world lines and the
    /// spawn places of its fibers (D-2029): only the rerun of a failing
    /// case and an entry of `cheby.failures` do.
    render: bool,
    /// Whether the case's network draws its faults (`with_network_faults`,
    /// D-1843, D-2220): refusals, resets and delays.
    faults: bool,
    /// The fiber whose draw is open (D-2054), by its control block's
    /// address, or 0: `property::draw_begin` and `draw_end` write it under
    /// the run's lock, and a decision reads it without that lock, which
    /// comes before the case's.
    drawer: AtomicUsize,
    /// The case's scope (D-2039), recorded by `sys_case_enter` and dropped
    /// when the case closes: a leaf lock of its own, so a decision reads
    /// whether the scope is being cancelled (D-2058) before it takes the
    /// case's lock, since a scope's lock may be held while a fiber of the
    /// case is woken.
    scope: Mutex<Option<Arc<ScopeState>>>,
    /// The members that wait on the system (D-2044, D-1971, D-2065): IO
    /// waits and waits behind a handle's lock held outside the case. Not
    /// under the lock, since an IO wait's count falls on the dispatcher.
    external: AtomicUsize,
    /// The case's group and the test's (D-2040), set when the case opens
    /// on a fiber of a runtime, taken by its finish: a leaf lock, never
    /// held while a group or a scope is closed.
    groups: Mutex<Option<CaseGroups>>,
    /// Whether the bases of the case's detached fibers have been cancelled
    /// for its drain (D-2050, D-2058): set by an ending's cancellation and
    /// by the first decision or pick that finds the case's scope being
    /// cancelled from outside, so that such a cancellation reaches them
    /// once ([`CaseSched::failing_drains`]).
    detached_cancelled: AtomicBool,
    /// The case's clock and timer heap (D-1836): a lock of its own, taken
    /// after the case's and after a channel's.
    time: CaseTime,
    /// The case's simulated network (D-1842, D-2222): a lock of its own,
    /// taken after the case's or alone, and before the time's.
    net: Mutex<CaseNet>,
    /// The runtime the case runs on, for the real timer of D-2031, which
    /// fires off every fiber ([`RealTimer`]); `None` on the thread backend.
    shared: Option<Weak<Shared>>,
    /// Everything else that changes. Its lock comes after the run's.
    inner: Mutex<CaseInner>,
    /// What the tests read of the case's finish ([`FinishSeen`]).
    #[cfg(test)]
    finish_seen: Mutex<FinishSeen>,
}

/// How the finish of a case waited for its members (D-2051), for the tests
/// that race the last leave against the finish's park and its fallback.
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FinishSeen {
    /// The parks of the body's fiber in [`wait_for_members`].
    pub(crate) parks: u32,
    /// The parks that the last member's leave woke.
    pub(crate) by_leave: u32,
    /// The parks that the fallback timer woke.
    pub(crate) by_fallback: u32,
    /// Whether the finish dissolved the case.
    pub(crate) dissolved: bool,
}

/// The part of a case under its lock.
#[derive(Debug)]
struct CaseInner {
    /// The fibers of the case in spawn order, the body's first.
    members: Vec<Member>,
    /// The number the next member gets.
    next_number: u32,
    /// The number of the member that acts, `None` while the case is idle,
    /// or [`RESERVED`] while an ending of a pick cancels the case's scope.
    acting: Option<u32>,
    /// The turn's epoch: it moves each time the turn moves or the acting
    /// member is woken, so the last phase of a park sees whether anything
    /// moved the turn since its first phase.
    epoch: u64,
    /// Whether the case is controlled, draining or dissolved.
    mode: CaseMode,
    /// The world that `sys_case_begin` gave.
    world: World,
    /// The world as the case reads and records it (D-2037, D-2046, D-2047).
    walk: Walk,
    /// The case's first ending (D-2049), once one came; with it the case
    /// drains (D-2050).
    ending: Option<Ending>,
    /// An ending that came while the body's fiber unwound from a panic
    /// (D-2070), the first such: dropped when that panic ends the body at
    /// the case's scope, and the case's ending when a scope of the body
    /// catches it (D-2102, [`CaseSched::body_unwound_close`]).
    pending: Option<Ending>,
    /// The body's panic reached the case's own scope: it is the case's
    /// ending, and every later one is dropped (D-2070).
    body_failed: bool,
    /// The open-case token (D-2052): the counts of the domain it is taken
    /// in, until the case closes.
    token: Option<Arc<DomainCounts>>,
    /// Whether the case has closed (step 8 of [`closing`]): no fiber joins
    /// it any more, so a fiber that a member of an ended case spawns is in
    /// no case.
    closed: bool,
    /// The members that have left the list so far, the body's fiber not
    /// counted: the finish's fallback reads whether one left between two
    /// of its looks (D-2051).
    left: u64,
    /// The wait header of the body's fiber while the finish waits for the
    /// last member ([`closing`], D-2051): the member that leaves the list
    /// last takes it and wakes the fiber.
    finisher: Option<Arc<WaitHeader>>,
    /// The real time the case has waited for its earliest timer while a
    /// member waits on the system (D-2031, D-2069).
    real: RealWait,
    /// Whether a detached fiber's panic is printed while the case drains
    /// with no ending recorded and no panic of the body's
    /// ([`CaseInner::prints_detached_panics`]): set when the case drains
    /// because its scope, or one around it, failed or is being cancelled
    /// (D-2058), so the cancellation came from outside (D-2078), and when
    /// its finish begins ([`closing`], D-2051, D-2084).
    unrecorded_prints: bool,
    /// How the body ended, for the finish (D-2090), set by
    /// [`CaseSched::body_ended`] before it begins
    /// ([`CaseInner::prints_detached_panics`]).
    body_end: BodyEnd,
    /// The number of the member that acted last, set when its turn ends
    /// ([`CaseInner::pass_on`]): D-2044's order puts it first among the
    /// candidates of the decision after a firing (D-2079), which it may
    /// have joined, woken by the firing.
    last_actor: Option<u32>,
}

/// The real waiting of a case whose members wait on the system (D-2031,
/// D-2069): the idle time adds up, and one real timer is armed for the
/// rest of the earliest timer's span. What counts toward a timer is the
/// idle time since its clock last moved and since that timer was armed,
/// whichever came later: an idle before the arming is no part of its span
/// (D-2031, D-2082). The case keeps one total that never falls, and its
/// value at the last move of the clock; each timer keeps its value at its
/// arming
/// ([`CaseTime::set_idle`], [`CaseTime::earliest_armed`]).
#[derive(Debug, Default)]
struct RealWait {
    /// When the case went idle, while it is idle.
    idle_since: Option<Instant>,
    /// The real idle time of the case so far, the idle in progress not
    /// counted. It never falls.
    total: Duration,
    /// `total` when the case's clock last moved.
    moved: Duration,
    /// The real timer of the idle in progress ([`RealTimer`]), if one is
    /// armed.
    timer: Option<TimerHandle>,
}

impl RealWait {
    /// The case's clock moved (D-2069): the count starts again from here,
    /// and the real timer, if any, is cancelled. Its target holds the case
    /// weakly and takes no lock when dropped, so this may run under the
    /// case's lock.
    fn clock_moved(&mut self, time: &CaseTime) {
        self.end_idle(time);
        self.moved = self.total;
        self.cancel_timer();
    }

    /// The idle in progress ends, as a member acts (D-2069): its time is
    /// added to the total, and the real timer is cancelled.
    fn idle_ended(&mut self, time: &CaseTime) {
        self.end_idle(time);
        self.cancel_timer();
    }

    /// Adds the idle in progress, if any, to the total, and gives the new
    /// total to the case's time, for the timers armed after it.
    fn end_idle(&mut self, time: &CaseTime) {
        if let Some(since) = self.idle_since.take() {
            self.total = self.total.saturating_add(since.elapsed());
            time.set_idle(self.total);
        }
    }

    /// The real idle time that counts toward a timer armed when the total
    /// was `armed`: the idle time since that arming and since the clock
    /// last moved (D-2031, D-2069, D-2082).
    fn waited(&self, armed: Duration) -> Duration {
        self.total.saturating_sub(armed.max(self.moved))
    }

    /// Cancels the real timer, if one is armed.
    fn cancel_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            let _: bool = timer.cancel();
        }
    }
}

/// What the case does after a pick, once its lock is released.
#[derive(Debug)]
enum Next {
    /// Nothing more: a member was chosen, or the case idles.
    Rest,
    /// The pick recorded an ending: the case's scope is cancelled first
    /// ([`after_ending`], D-2050).
    Ended,
    /// The case's earliest timers fire, with no lock held, and the turn
    /// then goes on ([`fire_and_go_on`], D-1836, D-2045).
    Fire(Firing),
    /// D-2031's real timer is armed for `after`, for the idle of turn epoch
    /// `epoch` ([`arm_real_wait`]).
    Wait { after: Duration, epoch: u64 },
    /// The pick chose to fire the earliest timers early (`with_timer_races`,
    /// D-2045): they fire with no lock held, the turn [`RESERVED`], and the
    /// same pick then decides again, for the turn that `passing` ends
    /// ([`go_on`]).
    Race { firing: Firing, passing: Passing },
}

/// The group of a case and the test's group it took the place of (D-2040).
#[derive(Debug, Clone)]
struct CaseGroups {
    /// The test's group, the body's fiber's again after the finish.
    test: Arc<DetachedGroup>,
    /// The case's group: its detached fibers' slots and its capture.
    case: Arc<DetachedGroup>,
}

/// A fiber of a case (D-2040).
#[derive(Debug)]
struct Member {
    /// Its control block. A member leaves the list before it is retired:
    /// the body's fiber when the case closes ([`closing`]), any other when
    /// its worker retires it ([`retiring`]), or at its base frame once the
    /// case has closed ([`member_released`]).
    fiber: FiberRef,
    /// Its number in the report: 1 for the body's fiber, then 2, 3, … in
    /// spawn order.
    number: u32,
    /// Where it is in taking turns (D-2041).
    phase: Phase,
    /// The operation of its last decision at a kernel's entry, such as
    /// `file::write` (D-2029): the operation of a wait for a handle's lock
    /// that the kernel then reaches ([`SwitchSite`], D-2074).
    last_op: Option<&'static str>,
    /// Its switch site while it waits for a handle's lock (D-2074) or on
    /// the system ([`SwitchSite`]): the operation and the published frame of
    /// the user's call, which no deadlock reads.
    turn_site: Option<(&'static str, usize)>,
}

/// Where a member is in taking turns (D-2041, D-2042, D-1841).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// It acts: it runs, or is queued to run, as the case's one fiber.
    Acting,
    /// Made, and not yet queued or held (between `create_fiber` and its
    /// arrival in `Shared::schedule`).
    InFlight,
    /// Runnable, held by the case until it is chosen.
    Held,
    /// Parked in a wait.
    Waiting,
    /// The acting member, waiting on a blocking job inside its turn
    /// (D-1841): no other member acts meanwhile.
    InTurn,
}

/// How the case controls its fibers (D-2050, D-2051).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaseMode {
    /// Its fibers act one at a time, as its world decides.
    Controlled,
    /// After an ending, or once the case's scope is being cancelled from
    /// outside (D-2058): the fibers act one at a time, the first candidate
    /// each time, and nothing is recorded or counted (D-2050).
    Draining,
    /// The fallback of the finish: the case holds no fiber any more
    /// (D-2051).
    Dissolved,
}

/// How the body of a case ended, which says whether a detached fiber's
/// panic that no ending records in the finish is printed (D-2084, D-2090).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyEnd {
    /// Not told: the body runs, or the case ends from outside its body,
    /// without `sys_case_end`: the drain after a cancellation from outside,
    /// `sys_fail` finding the case open, or an unwinding passing it
    /// (`property::end_case_from_outside`). The panic is printed unless the
    /// body's own panic is the ending (D-2070).
    Unknown,
    /// The body returned a value, as `sys_case_end` says: printed, as for
    /// [`BodyEnd::Unknown`].
    Returned,
    /// The body returned `Err`, failed or panicked: dropped, since the
    /// report shows why the case failed, and the print would come again
    /// with every shrink run.
    Failed,
    /// The case was skipped, also by `assume`'s panic: printed, since a
    /// skipped case shows no failure.
    Skipped,
}

/// The world a case begins with (D-2037, D-2045, D-2046, D-2047).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct World {
    /// How the case reads its choices (D-1963): a generated case walks, a
    /// replay reads `prefix`, leniently or strictly.
    pub(crate) mode: Mode,
    /// The world choices to replay; empty for a generated case.
    pub(crate) prefix: Vec<i64>,
    /// The case's fresh-stream state, which seeds the walk of a generated
    /// case (D-2046).
    pub(crate) stream: u64,
    /// Whether the case renders its draws, and so its world lines (D-2029).
    pub(crate) render: bool,
    /// Whether "fire the earliest timer" is a candidate of every decision
    /// (`with_timer_races`, D-2045).
    pub(crate) races: bool,
    /// Whether the network draws its faults (`with_network_faults`,
    /// D-1843, D-2220).
    pub(crate) faults: bool,
}

impl Default for World {
    /// The world of a generated case with no stream, no rendering, no
    /// races and no network faults.
    fn default() -> Self {
        Self {
            mode: Mode::Generate,
            prefix: Vec::new(),
            stream: 0,
            render: false,
            races: false,
            faults: false,
        }
    }
}

/// The world as a case reads and records it (D-2037, D-2046, D-2047).
#[derive(Debug, Default)]
struct Walk {
    /// The next choice of the prefix to read.
    cursor: usize,
    /// The choices the case recorded, one per decision with two candidates
    /// or more, and one per select's arm and world choice of the network
    /// with two or more (D-2075, D-2224), in the order made.
    record: Vec<i64>,
    /// The world lines of a rendered case (D-2029, D-2066, D-2067), one per
    /// recorded choice that was not 0, each with its newline.
    lines: Vec<String>,
    /// The fibers that a line has named, so that only the first line that
    /// names one adds where it was spawned (D-2029).
    mentioned: Vec<u32>,
    /// Where each member of a rendered case was spawned, by number.
    spawned: Vec<(u32, String)>,
    /// The state of a generated case's walk (D-2046).
    state: u64,
    /// The decisions counted so far (D-2037).
    decisions: u64,
    /// A strict replay read a choice above its bound (D-2047).
    overrun: bool,
}

/// How a case ended, apart from its body (D-2049): the first ending wins,
/// and takes the place of the body's own end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    /// Every fiber of the case waits for something that only the case
    /// could give (D-1838): the text, `all fibers are blocked` and D-858's
    /// lines of every member.
    Deadlock(String),
    /// The case took more than [`MAX_DECISIONS`] decisions (D-1805,
    /// D-2037).
    Limit,
    /// `process::exit` in the case, with the normalized status (D-2056).
    Exit(i64),
    /// A detached fiber of the case panicked (D-2028): its panic as
    /// `fiber::show` gives it, and its backtrace (D-2053).
    DetachedPanic {
        report: String,
        backtrace: Option<Box<str>>,
    },
    /// A panic of what the case does not control on the thread backend,
    /// until M6: a spawn, a timer or a socket (D-2036, D-2215). An
    /// `Explicit` panic of unknown location, raised as well.
    Uncontrolled(Uncontrolled),
}

impl Ending {
    /// The text the report shows for the ending (D-2049).
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Deadlock(text) => text.clone(),
            Self::Limit => format!("case did not finish in {MAX_DECISIONS} decisions"),
            Self::Exit(status) => format!("process::exit called with status {status}"),
            Self::DetachedPanic { report, .. } => report.clone(),
            Self::Uncontrolled(what) => {
                format!("panicked at {UNKNOWN_PLACE}:\n{}", what.message())
            }
        }
    }

    /// Whether the case keeps a backtrace for the ending (D-2053): the
    /// panics do, a deadlock, the limit and an exit do not.
    pub(crate) const fn keeps_backtrace(&self) -> bool {
        match self {
            Self::DetachedPanic { .. } | Self::Uncontrolled(_) => true,
            Self::Deadlock(_) | Self::Limit | Self::Exit(_) => false,
        }
    }
}

/// What the case leaves for its run's last case (D-2047): its world record
/// and lines, whether a strict replay could not follow its world, and the
/// text and backtrace of its ending.
#[derive(Debug, Default)]
pub(crate) struct WorldEnd {
    /// The recorded world choices.
    pub(crate) record: Vec<i64>,
    /// The world lines, each with its newline.
    pub(crate) lines: String,
    /// A strict replay read a world choice above its bound.
    pub(crate) overrun: bool,
    /// A strict replay left non-zero world choices unread.
    pub(crate) unread: bool,
    /// The text of the case's ending (D-2049), if it has one.
    pub(crate) ending: Option<String>,
    /// The backtrace the last case keeps (D-2053).
    pub(crate) backtrace: EndBacktrace,
}

/// The backtrace that the last case keeps (D-2053): an ending keeps the
/// backtrace of its own panic only, and one without a panic keeps none.
#[derive(Debug, Default)]
pub(crate) enum EndBacktrace {
    /// The one the case kept: with no ending, or after an uncontrolled panic,
    /// whose raise the case kept.
    #[default]
    Kept,
    /// The ending's own: a detached fiber's panic's, or none after a
    /// deadlock, the limit and an exit.
    Ending(Option<Box<str>>),
}

/// What a decision chose (D-2037): the index of the candidate, and whether
/// it ended the case by the limit, whose scope the caller then cancels with
/// no lock held.
#[derive(Debug, Clone, Copy)]
struct Decided {
    choice: usize,
    recorded: bool,
    ended: bool,
}

/// The order of a kernel's candidates (D-1834, D-2033, D-2044).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    /// The acting fiber first, then the held members in spawn order.
    Stay,
    /// The held members in spawn order, then the yielding fiber
    /// (`fiber::yield_now`, D-2033).
    Yield,
}

impl CaseInner {
    /// Whether the members take turns: controlled or draining, not closed.
    fn takes_turns(&self) -> bool {
        !self.closed
            && match self.mode {
                CaseMode::Controlled | CaseMode::Draining => true,
                CaseMode::Dissolved => false,
            }
    }

    /// The member whose control block is `fiber`: a scan of the list, as
    /// every lookup of a member is, which a case with many fibers would
    /// feel on each wake (an index on the fiber would replace it).
    fn member_mut(&mut self, fiber: FiberRef) -> Option<&mut Member> {
        self.members.iter_mut().find(|member| member.fiber == fiber)
    }

    /// The pick when the acting member's turn ends (D-2041, D-2044): it
    /// waits or it ends, as `passing` says. The candidates are the held
    /// members in D-2044's order, the member that acted last first when it
    /// is held, then the others in spawn order
    /// ([`CaseInner::nth_held_last_first`]). The last actor is not held
    /// when its turn ends, so the first pick has the held members in spawn
    /// order; the pick that a race firing takes again (D-2045) may find it
    /// held, woken by the firing, and then choice 0 lets it go on
    /// (D-1834). The case decides among them (D-2037, D-2046, D-2047), and
    /// the one chosen becomes the acting one. With none the case fires its
    /// timers, waits for them in real time, is deadlocked or idles
    /// ([`CaseInner::idle_step`], D-1836, D-2031, D-1838, D-2049).
    /// `failing` says that the case's scope is being cancelled, read before
    /// the lock: the case then drains (D-2058). Returns the member to place
    /// and what the caller does next with no lock held ([`Next`], D-2050).
    /// A pick that records an
    /// ending, a deadlock or the limit, places nobody: it keeps the turn
    /// [`RESERVED`], so that every member the cancellation wakes is held,
    /// and the caller gives the turn on once the scope is cancelled
    /// ([`after_ending`]).
    fn pass_on(
        &mut self,
        passing: Passing,
        time: &CaseTime,
        external: usize,
        failing: bool,
    ) -> (Option<FiberRef>, Next) {
        self.epoch = self.epoch.wrapping_add(1);
        if failing {
            self.drain_failing();
        }
        // D-2044, D-2079: the fiber whose turn ends acted last.
        if let Some(number) = self.acting.filter(|&number| number != RESERVED) {
            self.last_actor = Some(number);
        }
        let held = self.held_count();
        if held == 0 {
            return (None, self.idle_step(time, external));
        }
        // D-2045, D-2094: under `with_timer_races` firing the earliest timers
        // is the last candidate of the pick, when the acting member waits and
        // when it ends.
        let race = self.races_now(time);
        let decided = self.decide(held.saturating_add(usize::from(race)));
        if decided.ended {
            // D-2050: the limit; the cancellation comes before the pick.
            self.acting = Some(RESERVED);
            return (None, Next::Ended);
        }
        let mut choice = decided.choice;
        if race && choice == held {
            let place = self.world.render.then(|| self.race_place(&passing));
            let place = place
                .as_ref()
                .map(|(at, first)| (at.as_str(), first.as_str()));
            if let Some(firing) = self.race_firing(time, place) {
                self.acting = Some(RESERVED);
                self.epoch = self.epoch.wrapping_add(1);
                return (None, Next::Race { firing, passing });
            }
            // No timer is armed any more: the first fiber acts.
            choice = 0;
        }
        // D-2044: on the pick that a race firing takes again, the member
        // whose turn ended is held when the firing woke it, and comes first.
        let Some(index) = self.nth_held_last_first(choice) else {
            return (None, Next::Rest);
        };
        let Some(member) = self.members.get_mut(index) else {
            return (None, Next::Rest);
        };
        member.phase = Phase::Acting;
        let (number, fiber) = (member.number, member.fiber);
        self.acting = Some(number);
        if decided.recorded && choice != 0 && self.world.render {
            let acts = self.acts(number);
            let line = match passing {
                Passing::Wait(Some((op, place))) => {
                    Some(format!("  switch at {place} in {op}: {acts}\n"))
                }
                // A wait with no last operation recorded, which published
                // neither a wait site nor a switch site (D-2074), has
                // neither place nor operation. Every wait of Cheby code
                // publishes one of the two, so only the waits of the
                // runtime's own tests, such as their `Mailbox`, reach this
                // arm.
                Passing::Wait(None) => None,
                Passing::End(from) => {
                    self.mention(from);
                    Some(format!("  switch at the end of fiber {from}: {acts}\n"))
                }
            };
            self.walk.lines.extend(line);
        }
        (Some(fiber), Next::Rest)
    }

    /// What the case does when no member can act (D-1836, D-2031, D-2069,
    /// D-1838; module documentation, "Time"). A controlled case with a
    /// timer pending fires its earliest timers when no member waits on the
    /// system, or once the real time it waited reaches the timer's span,
    /// with the turn [`RESERVED`]; otherwise it idles and waits for the rest
    /// of the span in real time. One with no timer pending and no wait on
    /// the system is deadlocked (D-2049); any other case idles, and the
    /// first member woken acts (D-2044). While the case drains, no timer
    /// fires and no deadlock is judged (D-2050).
    fn idle_step(&mut self, time: &CaseTime, external: usize) -> Next {
        if self.mode == CaseMode::Controlled
            && time.pending() > 0
            && let Some((at, armed)) = time.earliest_armed()
        {
            let span = real_span(at.saturating_sub(time.now()));
            match span.checked_sub(self.real.waited(armed)) {
                Some(left) if external > 0 && !left.is_zero() => {
                    self.go_idle();
                    return Next::Wait {
                        after: left,
                        epoch: self.epoch,
                    };
                }
                Some(_) | None => {
                    if let Some(firing) = time.take_earliest() {
                        self.real.clock_moved(time);
                        self.acting = Some(RESERVED);
                        self.epoch = self.epoch.wrapping_add(1);
                        return Next::Fire(firing);
                    }
                }
            }
        }
        let ended = self.mode == CaseMode::Controlled
            && external == 0
            && self
                .deadlock_text()
                .is_some_and(|text| self.end_with(Ending::Deadlock(text)));
        if ended {
            self.acting = Some(RESERVED);
            return Next::Ended;
        }
        self.go_idle();
        Next::Rest
    }

    /// Where a race firing chosen at the pick of `passing` is written to
    /// have happened, in a rendered case: the place of the wait, or
    /// `<unknown location>` for a wait with no site (D-2097), or `the end of
    /// fiber <n>` (D-2094), which mentions fiber `n`. With it comes what the
    /// first line of the firing adds to that place: ` (spawned at <place>)`
    /// when that line is the first of the report to name fiber `n`
    /// (D-2101, D-2029), and nothing otherwise.
    fn race_place(&mut self, passing: &Passing) -> (String, String) {
        match passing {
            Passing::Wait(Some((_, place))) => (place.clone(), String::new()),
            Passing::Wait(None) => (UNKNOWN_PLACE.to_owned(), String::new()),
            Passing::End(from) => (format!("the end of fiber {from}"), self.spawn_place(*from)),
        }
    }

    /// Whether firing the earliest timers is a candidate of a decision now
    /// (`with_timer_races`, D-2045): the case races its timers, it is
    /// controlled, and a timer of it is armed. The candidate is the last
    /// one, after every fiber.
    fn races_now(&self, time: &CaseTime) -> bool {
        self.world.races && self.mode == CaseMode::Controlled && time.earliest_armed().is_some()
    }

    /// The race firing that a decision chose (D-2045, D-2068): every timer
    /// at the earliest deadline is settled, in arming order, and the clock
    /// moves to it, which starts D-2031's real wait again (D-2069). A
    /// rendered case, which passes `place`, writes one line per timer, in
    /// the order they were armed, `  timer of <operation> fired early at
    /// <place>`, the place of the decision: the call, the wait of a pick,
    /// `<unknown location>` for a wait with no site, or `the end of fiber
    /// <n>` (D-2029, D-2094, D-2097). The second part of `place` follows the
    /// place on the first of these lines only: the spawn place of the fiber
    /// whose end it is, when no line named that fiber before (D-2101). The
    /// caller fires it with no lock held, and the decision is then taken
    /// again. `None` when no timer is armed any more.
    fn race_firing(&mut self, time: &CaseTime, place: Option<(&str, &str)>) -> Option<Firing> {
        let firing = time.take_earliest()?;
        self.real.clock_moved(time);
        if self.world.render
            && let Some((place, mut first)) = place
        {
            for op in firing.ops() {
                let op = op.name();
                self.walk
                    .lines
                    .push(format!("  timer of {op} fired early at {place}{first}\n"));
                first = "";
            }
        }
        Some(firing)
    }

    /// No member acts: the case idles, and its idle time starts to count
    /// toward D-2031's real wait (D-2069).
    fn go_idle(&mut self) {
        self.acting = None;
        if self.real.idle_since.is_none() {
            self.real.idle_since = Some(Instant::now());
        }
    }

    /// Gives on the turn that a pick's ending kept [`RESERVED`], once the
    /// case's scope is cancelled (D-2050): to the first held member in
    /// spawn order, the drain's first candidate, which the caller places;
    /// with none the case is idle, and the first member woken acts. Nothing
    /// when the turn is no longer reserved: the case dissolved meanwhile.
    fn resume(&mut self) -> Option<FiberRef> {
        if !self.takes_turns() || self.acting != Some(RESERVED) {
            return None;
        }
        self.give_on()
    }

    /// Gives the turn to the first held member in spawn order, which the
    /// caller places, or leaves the case idle with none held: after a
    /// pick's ending ([`CaseInner::resume`]) and when the body's fiber
    /// leaves the list at the finish ([`closing`]), both while the case
    /// drains, whose first candidate this is (D-2050).
    fn give_on(&mut self) -> Option<FiberRef> {
        self.epoch = self.epoch.wrapping_add(1);
        let Some(member) = self
            .members
            .iter_mut()
            .find(|member| member.phase == Phase::Held)
        else {
            self.acting = None;
            return None;
        };
        member.phase = Phase::Acting;
        self.acting = Some(member.number);
        Some(member.fiber)
    }

    /// The number of held members.
    fn held_count(&self) -> usize {
        self.members
            .iter()
            .filter(|member| member.phase == Phase::Held)
            .count()
    }

    /// The index in the list of the `n`th held member, from 0, in D-2044's
    /// order at a pick ([`CaseInner::pass_on`]) and after a firing
    /// (D-2079): the member that acted last first, when it is held, then
    /// the other held members in spawn order.
    fn nth_held_last_first(&self, n: usize) -> Option<usize> {
        let last = self.last_actor.and_then(|number| {
            self.members
                .iter()
                .position(|member| member.number == number && member.phase == Phase::Held)
        });
        let rest = self
            .members
            .iter()
            .enumerate()
            .filter(|&(index, member)| member.phase == Phase::Held && Some(index) != last)
            .map(|(index, _)| index);
        last.into_iter().chain(rest).nth(n)
    }

    /// The index in the list of the `n`th held member, from 0.
    fn nth_held(&self, n: usize) -> Option<usize> {
        self.members
            .iter()
            .enumerate()
            .filter(|(_, member)| member.phase == Phase::Held)
            .nth(n)
            .map(|(index, _)| index)
    }

    /// One decision among `candidates` (D-2037, D-2046, D-2047): counted
    /// unless the case drains, and recorded when there are two candidates
    /// or more ([`CaseInner::choose`]). The decision after the
    /// [`MAX_DECISIONS`]th ends the case with [`Ending::Limit`], and the
    /// caller then cancels the case's scope.
    fn decide(&mut self, candidates: usize) -> Decided {
        let unrecorded = Decided {
            choice: 0,
            recorded: false,
            ended: false,
        };
        match self.mode {
            CaseMode::Controlled => {}
            CaseMode::Draining | CaseMode::Dissolved => return unrecorded,
        }
        if candidates == 0 {
            return unrecorded;
        }
        self.walk.decisions = self.walk.decisions.saturating_add(1);
        if self.walk.decisions > MAX_DECISIONS {
            let ended = self.end_with(Ending::Limit);
            return Decided {
                ended,
                ..unrecorded
            };
        }
        self.choose(candidates)
    }

    /// One choice among `candidates`, recorded when there are two or more
    /// and counted as no decision (D-2047): a decision's, a select's choice
    /// of an arm (D-2075), and a world choice of the case's network
    /// (D-2224, [`CaseInner::network_choice`]). Nothing while the case drains (D-2050).
    /// A generated case walks; a replay reads its prefix, 0 past its end, a
    /// choice above the bound read as the bound, which a strict replay
    /// marks as an overrun.
    fn choose(&mut self, candidates: usize) -> Decided {
        let unrecorded = Decided {
            choice: 0,
            recorded: false,
            ended: false,
        };
        match self.mode {
            CaseMode::Controlled => {}
            CaseMode::Draining | CaseMode::Dissolved => return unrecorded,
        }
        if candidates < 2 {
            return unrecorded;
        }
        let bound = candidates.saturating_sub(1);
        let choice = match self.world.mode {
            Mode::Generate => self.walk.step(candidates),
            Mode::Lenient | Mode::Strict => {
                let read = self
                    .world
                    .prefix
                    .get(self.walk.cursor)
                    .copied()
                    .unwrap_or(0);
                self.walk.cursor = self.walk.cursor.saturating_add(1);
                let read = usize::try_from(read).unwrap_or(usize::MAX);
                if read > bound && self.world.mode == Mode::Strict {
                    self.walk.overrun = true;
                }
                read.min(bound)
            }
        };
        self.walk
            .record
            .push(i64::try_from(choice).unwrap_or(i64::MAX));
        Decided {
            choice,
            recorded: true,
            ended: false,
        }
    }

    /// A world choice of the case's network among `candidates`, made by
    /// `me`, the acting member (D-1843, D-2224): recorded and not counted,
    /// as [`CaseInner::choose`] makes it, and 0, the faithful outcome, while
    /// the case drains or for fewer than two candidates. When the case
    /// renders and the choice is not 0, `line` writes its world line from
    /// the choice and the operation and place of the decision point `op`
    /// (D-2216), as [`decision_site`] gives them for a switch there.
    fn network_choice(
        &mut self,
        me: &ExecCtx,
        candidates: usize,
        op: &'static str,
        line: impl FnOnce(usize, &str, &str) -> String,
    ) -> usize {
        let decided = self.choose(candidates);
        if decided.recorded && decided.choice != 0 && self.world.render {
            let (op, place) = decision_site(me, op, me.wait_frame());
            self.walk.lines.push(line(decided.choice, op, &place));
        }
        decided.choice
    }

    /// The pick after the case's timers fired at idle (D-2045, D-2079), with
    /// the turn [`RESERVED`], so every member the firing woke is held. With
    /// two held or more the member that acts next is a decision among them,
    /// in D-2044's order: the member that acted last first, when the firing
    /// woke it, then the others in spawn order
    /// ([`CaseInner::nth_held_last_first`]), counted and recorded. A
    /// rendered case writes `  switch after the timers at <place>: fiber <m>
    /// acts` when it is not the first, the place being the wait of fiber
    /// `<m>` that the firing ended (D-2029): its wait site, or for a wait
    /// for a handle's lock or on the system its switch site (D-2074). A
    /// member that the system woke while the turn was reserved for the
    /// firing is held as well, so it is a candidate too, and a firing that
    /// woke one fiber is a decision when the system woke another (D-2086).
    /// One member held acts with no decision; with none the case looks again
    /// ([`CaseInner::idle_step`]). Under `with_timer_races` the decision has
    /// no race candidate: it is no decision point of D-2043's table, and the
    /// woken fiber's next decision point offers one (D-2096). `failing`
    /// says that the case's scope is being cancelled, read before the lock,
    /// as for every decision: the case then drains (D-2058), and the first
    /// candidate acts with nothing recorded or counted. A decision that ends
    /// the case by the limit keeps the turn reserved, and the caller cancels
    /// the case's scope first (D-2050).
    fn after_firing(
        &mut self,
        time: &CaseTime,
        external: usize,
        failing: bool,
    ) -> (Option<FiberRef>, Next) {
        if failing {
            self.drain_failing();
        }
        let held = self.held_count();
        if held == 0 {
            return (None, self.idle_step(time, external));
        }
        if held == 1 {
            return (self.give_on(), Next::Rest);
        }
        self.epoch = self.epoch.wrapping_add(1);
        let decided = self.decide(held);
        if decided.ended {
            return (None, Next::Ended);
        }
        let Some(index) = self.nth_held_last_first(decided.choice) else {
            return (self.give_on(), Next::Rest);
        };
        let Some(member) = self.members.get_mut(index) else {
            return (self.give_on(), Next::Rest);
        };
        member.phase = Phase::Acting;
        let (number, fiber) = (member.number, member.fiber);
        self.acting = Some(number);
        if decided.recorded && decided.choice != 0 && self.world.render {
            // SAFETY: a member in the list is not retired, and a held one is
            // in no queue and not placed while the case's lock is held, so
            // its stack holds still; its wait site is the wait the firing
            // ended, which only the fiber clears once it runs.
            let ctx = unsafe { fiber.ctx() };
            let turn_site = self.members.get(index).and_then(|member| member.turn_site);
            let place = scope_name(ctx).map_or_else(
                || {
                    wait_site(ctx)
                        .map(|(_, place)| place)
                        .or_else(|| turn_site.map(|(_, frame)| place_of(ctx, frame)))
                        .unwrap_or_else(|| UNKNOWN_PLACE.to_owned())
                },
                |name| name.place,
            );
            let acts = self.acts(number);
            self.walk
                .lines
                .push(format!("  switch after the timers at {place}: {acts}\n"));
        }
        (Some(fiber), Next::Rest)
    }

    /// Records `ending` as the case's ending, unless it has one, it drains
    /// or has dissolved, or the body's panic reached the case's scope, which
    /// then stays the ending (D-2049, D-2070). While the body's fiber
    /// unwinds from a panic, the first ending is kept aside: that panic is
    /// the case's ending only if it ends the body, and a scope of the body
    /// may catch it ([`CaseSched::body_unwound_close`]). An ending kept
    /// aside before is earlier, and wins. Whether an ending was recorded:
    /// the case then drains (D-2050), and the caller cancels its scope with
    /// no lock held.
    fn end_with(&mut self, ending: Ending) -> bool {
        if !self.may_end() {
            return false;
        }
        if self.body_unwinds_from_a_panic() {
            self.pending.get_or_insert(ending);
            return false;
        }
        let first = self.pending.take().unwrap_or(ending);
        self.record_ending(first)
    }

    /// Records `ending` with no test of the body's unwinding (D-2049),
    /// unless the case has an ending, drains, has dissolved or closed, or
    /// the body's panic is its ending: the case then drains (D-2050).
    fn record_ending(&mut self, ending: Ending) -> bool {
        if !self.may_end() {
            return false;
        }
        self.ending = Some(ending);
        self.drain();
        true
    }

    /// Whether an ending may still be recorded: the case has none, the
    /// body's panic is not its ending, and it is controlled and open.
    fn may_end(&self) -> bool {
        self.ending.is_none()
            && !self.body_failed
            && !self.closed
            && self.mode == CaseMode::Controlled
    }

    /// Whether the body's fiber, member 1, is unwinding from a panic of its
    /// own (D-2070). Its record is a leaf lock, read under the case's lock
    /// while the fiber is in the list, so not retired.
    fn body_unwinds_from_a_panic(&self) -> bool {
        self.members
            .iter()
            .find(|member| member.number == 1)
            .is_some_and(|member| {
                // SAFETY: a member in the list is not retired (`retiring`
                // and `closing` take it out under this lock first).
                let ctx = unsafe { member.fiber.ctx() };
                crate::unwind::record::peek_kind(ctx) == Some(RecordKind::Panic)
            })
    }

    /// The case drains (D-2050, D-2058): its world is frozen.
    fn drain(&mut self) {
        match self.mode {
            CaseMode::Controlled => self.mode = CaseMode::Draining,
            CaseMode::Draining | CaseMode::Dissolved => {}
        }
    }

    /// The case drains because its scope, or one around it, failed or is
    /// being cancelled (D-2058), read before the case's lock was taken.
    fn drain_failing(&mut self) {
        self.unrecorded_prints = true;
        self.drain();
    }

    /// Whether a detached fiber's panic now is printed as outside a case
    /// (D-2078, D-2084, D-669): the case drains for a cancellation from
    /// outside, or its finish has begun, and it has no ending, none kept
    /// aside and no panic of the body's, which would be one (D-2049,
    /// D-2070). A panic of the body also fails the case's scope, which a
    /// decision reads as a drain with no ending, so the body's unwinding is
    /// read too. Once the body has ended through `sys_case_end`, how it
    /// ended decides instead (D-2090): printed after a returned value or a
    /// skip, whose `assume` panics too, and dropped after `Err`, a failure
    /// or a panic.
    fn prints_detached_panics(&self) -> bool {
        self.mode == CaseMode::Draining
            && self.unrecorded_prints
            && self.ending.is_none()
            && self.pending.is_none()
            && match self.body_end {
                BodyEnd::Unknown | BodyEnd::Returned => {
                    !self.body_failed && !self.body_unwinds_from_a_panic()
                }
                BodyEnd::Failed => false,
                BodyEnd::Skipped => true,
            }
    }

    /// The text of a deadlock of the case (D-1838, D-2049): every member
    /// waits, parked with a wait site, and the lines name each one, in
    /// D-858's order. `None` when a member is not parked in such a wait
    /// (made and not yet queued, woken and not yet placed, or waiting for a
    /// handle's lock, D-2065), so the case is only idle. Read under the
    /// case's lock, which no member's wake can pass, so no member runs
    /// while its stack is walked.
    fn deadlock_text(&self) -> Option<String> {
        let mut lines = Vec::with_capacity(self.members.len());
        for member in &self.members {
            if member.phase != Phase::Waiting {
                return None;
            }
            // SAFETY: a member in the list is not retired, and a parked one
            // is not placed while the case's lock is held.
            let ctx = unsafe { member.fiber.ctx() };
            lines.push(deadlock::case_line(ctx)?);
        }
        if lines.is_empty() {
            return None;
        }
        let text = deadlock::render_with(DEADLOCK_HEADER, lines);
        Some(text.trim_end_matches('\n').to_owned())
    }

    /// `fiber <number> acts`, with where it was spawned on the first line
    /// that names it (D-2029); fiber 1 never has a spawn place (D-2071).
    fn acts(&mut self, number: u32) -> String {
        let spawned = self.spawn_place(number);
        format!("fiber {number} acts{spawned}")
    }

    /// Marks fiber `number` as named by a line, and gives what follows its
    /// name there: ` (spawned at <place>)` on the first line that names it
    /// (D-2029, D-2101), and nothing on a later one or for fiber 1, the
    /// body's, which has no spawn place (D-2071).
    fn spawn_place(&mut self, number: u32) -> String {
        if !self.mention(number) || number == 1 {
            return String::new();
        }
        let place = self
            .walk
            .spawned
            .iter()
            .find(|(spawned, _)| *spawned == number)
            .map_or(UNKNOWN_PLACE, |(_, place)| place.as_str());
        format!(" (spawned at {place})")
    }

    /// Marks fiber `number` as named by a line; whether it is the first.
    fn mention(&mut self, number: u32) -> bool {
        if self.walk.mentioned.contains(&number) {
            return false;
        }
        self.walk.mentioned.push(number);
        true
    }

    /// Takes a member out of the list, by its index, for good: counted as
    /// left, and, when it was the last, the finish's wait header is
    /// returned, so the caller wakes the body's fiber once the lock is
    /// released (D-2051).
    fn leave(&mut self, at: usize) -> (Member, Option<Arc<WaitHeader>>) {
        let member = self.members.remove(at);
        self.left = self.left.saturating_add(1);
        let finisher = if self.members.is_empty() {
            self.finisher.take()
        } else {
            None
        };
        (member, finisher)
    }

    /// What the finish's fallback finds of the members left (D-2051,
    /// D-786): `None` while one of them may still make progress, else how
    /// many fibers the finish leaves behind if it dissolves the case now.
    /// A member blocked in a system call (D-786's mark) cannot be stopped;
    /// a held one waits for the acting member; any other is stuck only
    /// when it is parked, in a wait that the case's cancellation did not
    /// break. The count is the blocked members, or, with none blocked, every
    /// member left, so that the test's leak check is skipped either way
    /// (D-833).
    fn stuck(&self) -> Option<usize> {
        let mut blocked = 0_usize;
        for member in &self.members {
            // SAFETY: a member in the list is not retired (`retiring` takes
            // it out under this lock first); only its atomics are read.
            let ctx = unsafe { member.fiber.ctx() };
            if ctx.sched.blocking() {
                blocked = blocked.saturating_add(1);
                continue;
            }
            match member.phase {
                Phase::Held => {}
                Phase::Acting | Phase::InFlight | Phase::Waiting | Phase::InTurn => {
                    let state = ctx.sched.state().load(Ordering::SeqCst);
                    if state != fiber_state::state::PARKED {
                        return None;
                    }
                }
            }
        }
        Some(if blocked > 0 {
            blocked
        } else {
            self.members.len()
        })
    }

    /// Holds no member any more (D-2051's fallback): the case is
    /// dissolved, and the members it held are returned to be placed.
    fn dissolve(&mut self) -> Vec<FiberRef> {
        self.mode = CaseMode::Dissolved;
        self.acting = None;
        self.epoch = self.epoch.wrapping_add(1);
        self.members
            .iter_mut()
            .filter(|member| member.phase == Phase::Held)
            .map(|member| {
                member.phase = Phase::Acting;
                member.fiber
            })
            .collect()
    }
}

/// Why the acting member's turn ends (D-2041), for the world line of the
/// pick (D-2029, D-2066).
#[derive(Debug)]
enum Passing {
    /// It waits: the operation and the place of its wait site, located in
    /// a rendered case only, or `None` for a wait with no site.
    Wait(Option<(&'static str, String)>),
    /// Fiber `n` ended.
    End(u32),
}

/// The constant of the walk's steps (`SplitMix64`).
const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// `SplitMix64`'s finalizer: the walk's mix (D-2046), not promised.
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Walk {
    /// The walk's state for a case of fresh-stream state `stream`
    /// (D-2046).
    const fn seeded(stream: u64) -> u64 {
        mix(stream ^ WALK_SALT)
    }

    /// The next word of the walk.
    const fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN);
        mix(self.state)
    }

    /// The walk's choice among `candidates`, two or more (D-2046): the
    /// first with a probability of about 3/4, else one uniformly.
    fn step(&mut self, candidates: usize) -> usize {
        if !self.next().is_multiple_of(4) {
            return 0;
        }
        let count = u64::try_from(candidates).unwrap_or(u64::MAX);
        self.next()
            .checked_rem(count)
            .and_then(|choice| usize::try_from(choice).ok())
            .unwrap_or(0)
    }
}

impl CaseSched {
    /// A new case whose body runs on `body`, its member 1 and its acting
    /// member, with `world`.
    pub(crate) fn begin(body: FiberRef, world: World) -> CaseRef {
        // D-2092: the rest of the runtime reaches the case code through the
        // table, which is there before the first case object is.
        case_hooks::install(&HOOKS);
        let walk = Walk {
            state: Walk::seeded(world.stream),
            ..Walk::default()
        };
        CaseRef::new(Arc::new(Self {
            id: NEXT_CASE.fetch_add(1, Ordering::Relaxed),
            render: world.render,
            faults: world.faults,
            drawer: AtomicUsize::new(0),
            scope: Mutex::new(None),
            external: AtomicUsize::new(0),
            groups: Mutex::new(None),
            detached_cancelled: AtomicBool::new(false),
            time: CaseTime::default(),
            net: Mutex::new(CaseNet::default()),
            // SAFETY: `body` is the running fiber, which calls this.
            shared: unsafe { body.ctx() }.sched.runtime().map(Arc::downgrade),
            #[cfg(test)]
            finish_seen: Mutex::new(FinishSeen::default()),
            inner: Mutex::new(CaseInner {
                members: vec![Member {
                    fiber: body,
                    number: 1,
                    phase: Phase::Acting,
                    last_op: None,
                    turn_site: None,
                }],
                next_number: 2,
                acting: Some(1),
                epoch: 0,
                mode: CaseMode::Controlled,
                world,
                walk,
                ending: None,
                pending: None,
                body_failed: false,
                token: None,
                closed: false,
                left: 0,
                finisher: None,
                real: RealWait::default(),
                unrecorded_prints: false,
                body_end: BodyEnd::Unknown,
                last_actor: None,
            }),
        }))
    }

    /// The case's id, never 0.
    pub(crate) const fn id(&self) -> u64 {
        self.id
    }
}

impl CaseRef {
    /// Adds `fiber`, made by a fiber of the case and not queued yet, as the
    /// next member (D-2040), and gives it the case's word and object;
    /// returns its number, or `None` when the case has closed and `fiber`
    /// belongs to no case. `spawned_at` is where it was spawned, located in
    /// a rendered case only, for the world lines (D-2029).
    ///
    /// The word is set after the case's lock is released, since the object
    /// slot is not taken under it, so a finish whose step 8 closed the case
    /// in between, clearing the words of the members it listed, would miss
    /// it: the case's lock is taken again, and the word cleared under it
    /// when the case has closed by then, as step 8 clears it. So no fiber
    /// keeps the word of a closed case.
    fn join(&self, fiber: FiberRef, spawned_at: Option<String>) -> Option<u32> {
        let number = {
            let mut inner = self.inner.lock();
            if inner.closed {
                return None;
            }
            let number = inner.next_number;
            inner.next_number = number.saturating_add(1);
            inner.members.push(Member {
                fiber,
                number,
                phase: Phase::InFlight,
                last_op: None,
                turn_site: None,
            });
            if let Some(place) = spawned_at {
                inner.walk.spawned.push((number, place));
            }
            number
        };
        // SAFETY: the fiber was just created and is not queued yet: only
        // its spawner, which calls this, knows it.
        unsafe { fiber.ctx() }
            .sched
            .set_case_ref(Some(self.clone()));
        let inner = self.inner.lock();
        if inner.closed {
            // SAFETY: as above; the word is an atomic, written under the
            // case's lock as step 8 of the finish writes it.
            unsafe { fiber.ctx() }.sched.set_case(0);
        }
        drop(inner);
        Some(number)
    }

    /// The number of `fiber` in the case's lines, 1 for the body's fiber
    /// and then 2, 3, … in spawn order (D-2029), or `None` for a fiber that
    /// is no member now: `property::sys_case_fiber` (D-2196), which only
    /// the code of `std::property` reaches (D-2092).
    pub(crate) fn member_number(&self, fiber: FiberRef) -> Option<u32> {
        self.inner
            .lock()
            .members
            .iter()
            .find(|member| member.fiber == fiber)
            .map(|member| member.number)
    }

    /// Records `scope` as the case's scope (D-2039): `sys_case_enter`, the
    /// first call in the body of the runner's `fiber::scope`. A second
    /// record is a broken invariant of std. The scope keeps the case
    /// weakly, so that the walk of a cancellation that marks it also
    /// cancels the bases of the case's detached fibers (D-2058,
    /// [`CaseSched::cancel_detached`]).
    pub(crate) fn enter(&self, scope: Arc<ScopeState>) {
        let mut slot = self.scope.lock();
        if slot.is_some() {
            drop(slot);
            fatal(format_args!(
                "`property::sys_case_enter` ran twice in one case"
            ));
        }
        scope.set_case_object(self.downgrade());
        *slot = Some(scope);
    }
}

impl CaseSched {
    /// Whether the case's scope, or a scope around it, has failed or is
    /// being cancelled: from outside the case (D-2058), or by an ending that
    /// cancelled it. The whole chain is read, as a scope's close reads it
    /// (`cancel::outermost_failing`): a cancellation's walk marks the
    /// outer scope and wakes its fibers, the body's among them, before it
    /// marks the case's scope. Read with no case lock held, since the
    /// scopes' locks come before it.
    fn scope_failing(&self) -> bool {
        let scope = self.scope.lock().clone();
        scope.is_some_and(|scope| cancel::outermost_failing(Some(&scope)).is_some())
    }

    /// [`CaseSched::scope_failing`] for a decision or a pick, which drains
    /// the case when it is true (D-2058). The drain is the one after an
    /// ending (D-2050), so it also cancels the bases of the case's detached
    /// fibers, which no scope of the case reaches (D-669): a detached
    /// member that keeps the turn while the case drains, such as one that
    /// polls a channel, would otherwise never let the body's fiber act.
    /// Once per case, with no lock held, like the read.
    fn failing_drains(&self) -> bool {
        let failing = self.scope_failing();
        if failing {
            self.cancel_detached();
        }
        failing
    }

    /// Cancels the bases of the case's detached fibers for its drain, once
    /// (D-2050, D-2058), and marks its group closing, so a detached spawn
    /// after it starts cancelled (D-800). With no lock held. The finish
    /// cancels them again, whatever this did ([`closing`]). The walk of a
    /// cancellation calls it too, once it has marked the case's scope with
    /// that scope's lock released (`ScopeState::case_scope_cancelled`), so
    /// that a cancellation from outside stops a detached member that loops
    /// with no decision point (D-2058).
    fn cancel_detached(&self) {
        if self.detached_cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let group = self.case_group();
        if let Some(group) = group {
            group.close_and_cancel();
        }
    }

    /// The body's fiber `me` closes one of its scopes while it unwinds
    /// (`property::restore_at_close`, step 2 of the close, before the close
    /// takes the record), D-2070 and D-2102. When the scope is the case's own and the
    /// body unwinds from a panic, that panic is the case's ending: an ending
    /// kept aside ([`CaseInner::end_with`]) and every later one are dropped.
    /// When it is a scope of the body inside the case's, the close catches
    /// the panic, or passes a cancellation through, so the ending kept aside
    /// becomes the case's ending, unless the case's scope or one around it
    /// is being cancelled, when the case drains with none (D-2058). Whether
    /// an ending was recorded: the caller drops the backtrace the case
    /// kept, for the body's panic, and cancels the case's scope once its
    /// locks are released (D-2050).
    fn body_unwound_close(&self, me: &ExecCtx) -> bool {
        let Some(scope) = self.scope.lock().clone() else {
            return false;
        };
        let own = !open_on(me, &scope);
        let failing = cancel::outermost_failing(Some(&scope)).is_some();
        if failing {
            // D-2058: the drain reaches the detached fibers too (D-2050).
            self.cancel_detached();
        }
        let panicked = crate::unwind::record::peek_kind(me) == Some(RecordKind::Panic);
        let mut inner = self.inner.lock();
        if own {
            inner.pending = None;
            inner.body_failed |= panicked;
            return false;
        }
        let Some(pending) = inner.pending.take() else {
            return false;
        };
        if failing {
            inner.drain_failing();
            return false;
        }
        inner.record_ending(pending)
    }

    /// Cancels the case's scope after an ending (D-2050), as
    /// `cancel_deadlocked_root` cancels a deadlocked root's: with no lock
    /// held. A case with no scope recorded has nothing to cancel.
    fn cancel_scope(&self) {
        let scope = self.scope.lock().clone();
        if let Some(scope) = scope {
            cancel::cancel(&scope);
        }
        // D-2050: the bases of its detached fibers too, which no scope of
        // the case reaches (D-669); a detached spawn after it starts
        // cancelled (D-800). A drain for a cancellation from outside then
        // has nothing more to cancel ([`CaseSched::failing_drains`]).
        self.detached_cancelled.store(true, Ordering::SeqCst);
        let group = self.case_group();
        if let Some(group) = group {
            group.close_and_cancel();
        }
    }

    /// The case's group, if the case has one (D-2040).
    fn case_group(&self) -> Option<Arc<DetachedGroup>> {
        self.groups
            .lock()
            .as_ref()
            .map(|groups| Arc::clone(&groups.case))
    }

    /// Records `ending` as the case's ending (D-2049, D-2070) and, when it
    /// was the first, drains the case and cancels its scope (D-2050):
    /// `property::mark` for an uncontrolled panic, with the run's lock held,
    /// which comes before the case's; the scope is cancelled by
    /// [`CaseSched::cancel_after_ending`] once that lock is released.
    /// Whether it was recorded.
    fn end_with(&self, ending: Ending) -> bool {
        self.inner.lock().end_with(ending)
    }

    /// [`CaseSched::end_with`] for `process::exit` with the normalized
    /// `status` (D-2056): `CaseRef::end_by_exit`.
    fn end_by_exit(&self, status: i64) -> bool {
        self.end_with(Ending::Exit(status))
    }

    /// [`CaseSched::end_with`] for the uncontrolled panic of `what` (D-1997):
    /// `CaseRef::end_uncontrolled`.
    fn end_uncontrolled(&self, what: Uncontrolled) -> bool {
        self.end_with(Ending::Uncontrolled(what))
    }

    /// Cancels the case's scope after [`CaseSched::end_with`] recorded an
    /// ending, with no lock held (D-2050).
    fn cancel_after_ending(&self) {
        self.cancel_scope();
    }

    /// The case's ending, if it has one (D-2049).
    #[cfg(test)]
    pub(crate) fn ending(&self) -> Option<Ending> {
        self.inner.lock().ending.clone()
    }

    /// Whether the case's ending keeps a backtrace (D-2053,
    /// [`Ending::keeps_backtrace`]), `None` while the case has no ending:
    /// `property::keep_backtrace`.
    fn ending_keeps_backtrace(&self) -> Option<bool> {
        self.inner
            .lock()
            .ending
            .as_ref()
            .map(Ending::keeps_backtrace)
    }

    /// Marks `fiber`'s draw as open, or none with `None` (D-2054):
    /// `property::draw_begin` and `draw_end`, under the run's lock.
    pub(crate) fn set_drawer(&self, fiber: Option<FiberRef>) {
        let word = fiber.map_or(0, |fiber| fiber.as_ptr().addr());
        self.drawer.store(word, Ordering::Relaxed);
    }

    /// Whether `fiber`'s draw is open (D-2054).
    pub(crate) fn draws(&self, fiber: FiberRef) -> bool {
        self.drawer.load(Ordering::Relaxed) == fiber.as_ptr().addr()
    }

    /// What the case leaves for its run's last case (D-2047): the world it
    /// recorded, its lines, whether a strict replay could not follow its
    /// world (a choice above its bound, or non-zero choices left unread),
    /// and its ending. `property::end_case`, under the run's lock.
    fn world_end(&self) -> WorldEnd {
        let mut inner = self.inner.lock();
        let strict = inner.world.mode == Mode::Strict;
        let unread = strict
            && inner
                .world
                .prefix
                .get(inner.walk.cursor..)
                .is_some_and(|left| left.iter().any(|&choice| choice != 0));
        let ending = inner.ending.as_ref().map(Ending::text);
        let backtrace = match &inner.ending {
            None | Some(Ending::Uncontrolled(_)) => EndBacktrace::Kept,
            Some(Ending::DetachedPanic { backtrace, .. }) => {
                EndBacktrace::Ending(backtrace.clone())
            }
            Some(Ending::Deadlock(_) | Ending::Limit | Ending::Exit(_)) => {
                EndBacktrace::Ending(None)
            }
        };
        WorldEnd {
            record: std::mem::take(&mut inner.walk.record),
            lines: inner.walk.lines.concat(),
            overrun: inner.walk.overrun,
            unread,
            ending,
            backtrace,
        }
    }

    /// Tells the case how its body ended, before its finish begins
    /// (D-2090). `property::end_case_as`, with no lock held.
    fn body_ended(&self, end: BodyEnd) {
        self.inner.lock().body_end = end;
    }

    /// Prints the panic `report` of a detached member that no ending
    /// records, as D-669 prints it, to the capture of the test's group,
    /// which `cheby test` keeps, rather than to the case's own, which a
    /// generated case drops (D-2084, D-1962): whether it printed. A case
    /// whose test's group has no capture, or that has no groups, prints
    /// nothing here, and the caller prints the report as outside a case:
    /// the case then has no capture either.
    fn print_to_test(&self, report: &PanicReport) -> bool {
        let capture = self
            .groups
            .lock()
            .as_ref()
            .and_then(|groups| groups.test.capture().cloned());
        let Some(capture) = capture else {
            return false;
        };
        capture.append_panic_report(&report.to_string());
        true
    }

    /// A member began to wait on the system (D-2044, D-1971).
    fn external_wait_began(&self) {
        self.external.fetch_add(1, Ordering::SeqCst);
    }

    /// A member's wait on the system ended: counted once, after its wake.
    fn external_wait_ended(&self) {
        if self.external.fetch_sub(1, Ordering::SeqCst) == 0 {
            fatal(format_args!("a case's external wait count fell below 0"));
        }
    }
}

impl Drop for CaseSched {
    fn drop(&mut self) {
        // D-2052: every case that took the open-case token released it when
        // it closed, so no domain stays unjudged for ever.
        debug_assert!(
            std::thread::panicking() || self.inner.get_mut().token.is_none(),
            "a case was dropped with its open-case token taken"
        );
    }
}

/// The hook of a case that begins on `me`, its body's fiber (D-2038):
/// `property::begin_case` calls it once the case is the run's open case
/// and the fiber's slot holds it. The fiber's case word and object are set
/// here, before the case's scope opens, so that scope's handle carries the
/// case's stamp, and the open-case token is taken in the fiber's domain
/// (D-2052); an isolated entry has no domain counts and takes none.
///
/// On a fiber of a runtime the body's fiber also swaps its group for the
/// case's (D-2040), which every fiber it spawns inherits: its detached
/// fibers fill the case's group's slots, and the case's writes go to the
/// group's capture, the test's own when `keep_output` says the run keeps
/// its output, a fresh one otherwise, and none when the test's group has
/// none (D-1962). The group shares the test's property home, so numbers,
/// the running flag and the session hold (D-1964); it is registered with
/// the runtime and the test's domain, so the monitor, a termination and
/// the shutdown see it, until the finish ends it.
pub(crate) fn opened(me: &ExecCtx, case: &CaseRef, keep_output: bool) {
    if let Some(counts) = deadlock::counts_of(me) {
        counts.case_opened();
        case.inner.lock().token = Some(counts);
    }
    if let (Some(shared), Some(test)) = (me.sched.runtime(), me.conc.group()) {
        let capture = test.capture().map(|capture| {
            if keep_output {
                Arc::clone(capture)
            } else {
                Capture::new()
            }
        });
        let group = DetachedGroup::for_case(&test, capture);
        shared.register_group(&group);
        group.add_domain(me.domain());
        me.conc.set_group(Some(Arc::clone(&group)));
        *case.groups.lock() = Some(CaseGroups { test, case: group });
    }
    me.sched.set_case_ref(Some(case.clone()));
}

/// The hook of a case that closes on `me`, its body's fiber, and the
/// case's finish (D-2051): `property::end_case` and `property::close_run`
/// call it once, after they took the case out of the run and released the
/// run's lock, on every way out of the case (the body's return, its
/// unwinding, a cancellation through an outer scope, the base frame of a
/// fiber that leaves its run open). In D-2051's order:
///
/// 1. the case's scope, closed by now, is let go, and the case drains
///    (D-2050): nothing more is recorded or counted; when that scope, or
///    one around it, is being cancelled, the drain is one for a
///    cancellation from outside (D-2058); either way the finish has begun,
///    so that a detached panic during the rest of it, with no ending
///    recorded, is printed to the test's capture (D-2078, D-2084);
/// 2. the bases of its detached fibers are cancelled, with no teardown
///    mark, so drop functions run (D-1839); the body's fiber then leaves
///    the list and gives the turn to the first held member;
/// 3. the body's fiber waits until the last member has left the list
///    ([`wait_for_members`]), in a park that a pending cancellation
///    cannot break, with D-786's fallback counted on the test's group;
/// 4. the case's timers are cleared, and D-2031's real timer cancelled;
///    then its network is cleared (D-2222);
/// 5. the case's children are ended (`process::registry::end_case`);
/// 6. the case's capture goes with its group, below, for a run that drops
///    its output; a kept run's output is the test's already;
/// 7. the case's temporary parent is removed (`file::remove_case_temp`);
/// 8. the case closes, so no fiber joins it any more; the words of the
///    members still in its list are cleared under its lock, the open-case
///    token is released (D-2052), and the fiber's case word is cleared and
///    its group swapped back.
fn closing(me: &ExecCtx, case: &CaseRef) {
    let body = FiberRef::from_ctx(me);
    // 1. A scope being cancelled from outside is read before the scope is
    // let go, since a body that unwinds from that cancellation straight to
    // its close may have taken no decision that read it (D-2058, D-2078).
    let failing = case.scope_failing();
    let scope = case.scope.lock().take();
    drop(scope);
    {
        let mut inner = case.inner.lock();
        if failing {
            inner.drain_failing();
        } else {
            inner.drain();
        }
        inner.unrecorded_prints = true;
    }
    // 2.
    let groups = case.groups.lock().clone();
    if let Some(groups) = &groups {
        groups.case.close_and_cancel();
    }
    let chosen = {
        let mut inner = case.inner.lock();
        let acted = inner
            .members
            .iter()
            .any(|member| member.fiber == body && inner.acting == Some(member.number));
        inner.members.retain(|member| member.fiber != body);
        if acted && inner.takes_turns() {
            inner.give_on()
        } else {
            None
        }
    };
    if let (Some(chosen), Some(shared)) = (chosen, me.sched.runtime()) {
        shared.place_runnable(chosen, current_worker(shared), Where::Local);
    }
    // 3.
    let left_behind = wait_for_members(me, case);
    if let (Some(fibers), Some(groups)) = (left_behind, &groups) {
        groups.test.add_case_skipped(fibers);
        groups.case.mark_stuck();
    }
    // 4.
    case.time.clear();
    case.inner.lock().real.cancel_timer();
    net::clear(case);
    // 5.
    #[cfg(unix)]
    crate::process::registry::end_case(me, case.id);
    // 6. Below, with the group.
    // 7.
    crate::file::remove_case_temp(me, case.id);
    // 8.
    let (token, empty) = {
        let mut inner = case.inner.lock();
        inner.closed = true;
        for member in &inner.members {
            // SAFETY: a member in the list is not retired (`retiring` takes
            // it out under this lock first); its word is an atomic, which
            // every test of it reads with one relaxed load.
            unsafe { member.fiber.ctx() }.sched.set_case(0);
        }
        (inner.token.take(), inner.members.is_empty())
    };
    if let Some(counts) = token {
        counts.case_closed();
    }
    me.sched.set_case_ref(None);
    let swapped = case.groups.lock().take();
    if let Some(groups) = swapped {
        me.conc.set_group(Some(Arc::clone(&groups.test)));
        // A dissolved case's members still hold the group, which the
        // runtime keeps seeing until they end.
        if empty && let Some(shared) = me.sched.runtime() {
            shared.unregister_group(&groups.case);
        }
    }
    drop(groups);
}

/// Step 3 of the finish (D-2051): `me`, the body's fiber, out of the
/// case's list, parks until the last member leaves it, woken by that
/// member's leave ([`CaseInner::leave`]). The park publishes no node to
/// the cancellation walk, so a pending cancellation cannot break it. A
/// timer on the runtime's heap (`Shared::arm_timer_internal`, the arm a
/// case's own needs use) wakes it every [`FINISH_POLL`] as well: when two
/// looks in a row, with no member gone between them, find that no member
/// left can make progress ([`CaseInner::stuck`]), the case dissolves,
/// its held members are placed, and the finish goes on without them. That
/// skips what D-786 must skip, such as a `@blocking` call reached before
/// an entry check, and a wait that the case's cancellation did not break.
/// Returns how many fibers it left behind, `None` when every member left.
fn wait_for_members(me: &ExecCtx, case: &CaseSched) -> Option<usize> {
    // An isolated entry spawns no fiber, so its case has no member.
    let shared = me.sched.runtime()?;
    let mut stuck_at: Option<u64> = None;
    loop {
        begin_park(me);
        let header = Arc::new(WaitHeader::new(me));
        {
            let mut inner = case.inner.lock();
            if inner.members.is_empty() {
                drop(inner);
                cancel_park(me);
                return None;
            }
            inner.finisher = Some(Arc::clone(&header));
        }
        let at = Instant::now()
            .checked_add(FINISH_POLL)
            .unwrap_or_else(Instant::now);
        let timer = shared.arm_timer_internal(
            at,
            Arc::new(FinishTimer {
                header: Arc::clone(&header),
            }),
        );
        park(me, AfterSwitch::Park(None));
        let _: bool = timer.cancel();
        #[cfg(test)]
        {
            let mut seen = case.finish_seen.lock();
            seen.parks = seen.parks.saturating_add(1);
            if header.arm() == FALLBACK_ARM {
                seen.by_fallback = seen.by_fallback.saturating_add(1);
            } else {
                seen.by_leave = seen.by_leave.saturating_add(1);
            }
        }
        let placed = {
            let mut inner = case.inner.lock();
            if inner
                .finisher
                .as_ref()
                .is_some_and(|finisher| Arc::ptr_eq(finisher, &header))
            {
                inner.finisher = None;
            }
            if header.arm() != FALLBACK_ARM || inner.members.is_empty() {
                stuck_at = None;
                continue;
            }
            match inner.stuck() {
                Some(fibers) if stuck_at == Some(inner.left) => Some((inner.dissolve(), fibers)),
                Some(_) => {
                    stuck_at = Some(inner.left);
                    None
                }
                None => {
                    stuck_at = None;
                    None
                }
            }
        };
        if let Some((held, fibers)) = placed {
            #[cfg(test)]
            {
                case.finish_seen.lock().dissolved = true;
            }
            let from = current_worker(shared);
            for fiber in held {
                shared.place_runnable(fiber, from, Where::Local);
            }
            return Some(fibers);
        }
    }
}

/// The finish's fallback (D-2051): wakes the body's fiber after
/// [`FINISH_POLL`] unless the last member's leave woke it first.
#[derive(Debug)]
struct FinishTimer {
    header: Arc<WaitHeader>,
}

impl TimerTarget for FinishTimer {
    fn fire(&self) {
        if self.header.try_settle_arm(WaitState::Claimed, FALLBACK_ARM) {
            // SAFETY: the timer won the finish's header, which the fiber
            // published under the case's lock after `begin_park`, so the
            // fiber is parking or parked on it and nothing else wakes it.
            unsafe { wake(self.header.fiber(), false) };
        }
    }
}

/// Wakes the body's fiber that waits in the finish for the last member
/// (D-2051), with `finisher`, the header that member took when it left
/// the list, after the case's lock is released; a fallback that woke the
/// fiber first wins the header, and this does nothing.
fn wake_finisher(finisher: Option<Arc<WaitHeader>>) {
    let Some(header) = finisher else {
        return;
    };
    if header.try_settle_arm(WaitState::Claimed, 0) {
        // SAFETY: this leave won the header, which the fiber published
        // under the case's lock while parking, so it is parking or parked on
        // it and nothing else wakes it: it is not retired.
        unsafe { wake(header.fiber(), false) };
    }
}

/// [`case_hooks::join`]: `child`, which `spawner` made inside `case` and
/// has not queued yet, joins it ([`CaseRef::join`], D-2040), with the
/// place it was spawned for the world lines of a rendered case (D-2029):
/// the spawner's published frame, at the spawn's kernel, or the place that
/// a function of std named the spawner's decisions by, such as the user's
/// call of `process::run` (D-2085).
fn join_spawned(spawner: &ExecCtx, case: &CaseRef, child: FiberRef) -> Option<u32> {
    let spawned_at = case.render.then(|| {
        scope_name(spawner).map_or_else(
            || place_of(spawner, spawner.wait_frame()),
            |name| name.place,
        )
    });
    case.join(child, spawned_at)
}

/// The hook of a member's end (D-2040): `property::release` on a fiber
/// that is a member, not the body's, calls it from the fiber's base frame
/// while the fiber is current. In a case that no longer takes turns the
/// member leaves the list at once; in one that takes turns it stays until
/// its worker retires it ([`retiring`]), which passes the turn on.
fn member_released(me: &ExecCtx, case: &CaseRef) {
    let fiber = FiberRef::from_ctx(me);
    let finisher = {
        let mut inner = case.inner.lock();
        if inner.takes_turns() {
            return;
        }
        let Some(at) = inner
            .members
            .iter()
            .position(|member| member.fiber == fiber)
        else {
            return;
        };
        inner.leave(at).1
    };
    wake_finisher(finisher);
}

/// A detached fiber of a case panicked (D-2028): `detached_main` asks
/// before it prints the panic, and a fiber whose case word is set has its
/// panic end the case at once, as `fiber::show` gives it and with its
/// backtrace, whose outer frames of the runner's modules go (D-2053,
/// `property::cut_outer_runner_frames`), or the backtrace of a list of
/// `run_parallel` whose panic it raises again (D-2209, D-2210,
/// `property::detached_backtrace`), unless the case has an ending
/// already or drains (D-2049, D-2070). The case's scope and the bases of
/// its detached fibers are then cancelled (D-2050). Whether the case takes
/// the panic: it is then not printed, as D-669 prints it outside a case. A
/// fiber that a dissolved case left behind (D-2051's fallback), or one of a
/// case that has closed, is in no case any more: its panic is printed. So
/// is the panic of one whose case drains for a cancellation from outside
/// with no ending recorded (D-2078), or whose finish has begun with none
/// after a body that returned a value or a skip (D-2084, D-2090): no report
/// would show it, and the property ends cancelled (D-2058), or the body has
/// passed or skipped. After a body that returned `Err` or failed, the
/// report shows why, and the panic is dropped (D-2090). That print goes to the test's capture
/// ([`CaseSched::print_to_test`]), which `cheby test` keeps, since the
/// case's own may be dropped (D-1962), and returns true; with no such
/// capture this returns false, and the caller prints. The scope's state is read first, with
/// no lock held, as a decision reads it, so a cancellation from outside
/// that no decision has seen yet drains the case here. After an ending, the
/// panic is dropped (D-2049).
fn detached_panicked(me: &ExecCtx, case: &CaseRef, report: &PanicReport) -> bool {
    let failing = case.failing_drains();
    // D-2210: a raise of a list's panic of `run_parallel` takes the list's
    // backtrace, as the body's does (D-2209). The run's lock is taken and
    // released here, before the case's.
    let backtrace = report.backtrace().map(|backtrace| {
        crate::property::detached_backtrace(me, backtrace, &report.message, &report.location)
    });
    let ending = Ending::DetachedPanic {
        report: format!("panicked at {}:\n{}", report.location, report.message),
        backtrace,
    };
    let ended = {
        let mut inner = case.inner.lock();
        if failing && !inner.closed {
            inner.drain_failing();
        }
        match inner.mode {
            CaseMode::Dissolved => return false,
            CaseMode::Controlled | CaseMode::Draining if inner.closed => return false,
            CaseMode::Draining if inner.prints_detached_panics() => None,
            CaseMode::Controlled | CaseMode::Draining => Some(inner.end_with(ending)),
        }
    };
    let Some(ended) = ended else {
        // D-2078, D-2084: printed as D-669 prints it, to the test's capture.
        return case.print_to_test(report);
    };
    if ended {
        case.cancel_after_ending();
    }
    true
}

/// The intercept of `Shared::schedule` (D-2041, D-2044) for `fiber`, whose
/// case word is set: whether the case holds it, in which case the caller
/// queues it nowhere. The acting member is placed as before, and so is the
/// member woken in an idle case, which becomes the acting one with no
/// choice; any other member is held. A fiber of a dissolved or closed
/// case, or one no longer in its list, is placed as every fiber is.
fn held_by_case(fiber: FiberRef, case: &CaseRef) -> bool {
    let mut inner = case.inner.lock();
    if !inner.takes_turns() {
        return false;
    }
    let acting = inner.acting;
    let Some(member) = inner.member_mut(fiber) else {
        return false;
    };
    let number = member.number;
    let phase = member.phase;
    match phase {
        // The acting member's blocking job ended (D-1841): it keeps the
        // turn and clears its own mark once it runs.
        Phase::InTurn => false,
        Phase::Acting | Phase::InFlight | Phase::Held | Phase::Waiting => match acting {
            // A yield check's requeue, or the acting member's own wake
            // after its park's first phase, which the park's last phase
            // then sees.
            Some(acting) if acting == number => {
                member.phase = Phase::Acting;
                if phase != Phase::Acting {
                    inner.epoch = inner.epoch.wrapping_add(1);
                }
                false
            }
            // An idle case: the woken member acts, with no choice
            // (D-2044), and the idle's real time counts toward the
            // case's real wait (D-2069).
            None => {
                member.phase = Phase::Acting;
                inner.acting = Some(number);
                inner.epoch = inner.epoch.wrapping_add(1);
                inner.real.idle_ended(&case.time);
                false
            }
            Some(_) => {
                member.phase = Phase::Held;
                true
            }
        },
    }
}

/// The first phase of a park (D-2041), on the worker after the switch and
/// before the `PARKING -> PARKED` exchange: under the case's lock the
/// acting member is marked waiting. Nothing is picked here. `None` for a
/// fiber in no case that takes turns, for one that is not the acting
/// member, and for one waiting inside its turn (D-1841), whose park passes
/// nothing.
fn parking(fiber: FiberRef, case: CaseRef) -> Option<Parking> {
    let parking = {
        let mut inner = case.inner.lock();
        if !inner.takes_turns() {
            return None;
        }
        let acting = inner.acting;
        let member = inner.member_mut(fiber)?;
        if member.phase != Phase::Acting || acting != Some(member.number) {
            return None;
        }
        member.phase = Phase::Waiting;
        let number = member.number;
        inner.epoch = inner.epoch.wrapping_add(1);
        (number, inner.epoch)
    };
    Some(Parking {
        case,
        number: parking.0,
        epoch: parking.1,
    })
}

/// The last phase of a park (D-2041), after the exchange succeeded: picks
/// the next member through the case object only, since the fiber may run
/// again on another worker by now, and only when nothing moved the turn
/// since the first phase. The chosen member is placed on worker `index`.
///
/// The pick is a decision (D-2041, D-2037), and a case where no member can
/// act and none waits on the system is deadlocked (D-1838, D-2049): its
/// ending is recorded here, and its scope cancelled after the lock is
/// released (D-2050). The scope's state is read first, with no lock held: a
/// case whose scope is being cancelled from outside drains instead
/// (D-2058), and a deadlock judged while such a cancellation began is taken
/// back once the scope is read again, so the property ends as D-1985 says.
fn parked(shared: &Shared, parking: Parking, index: usize) {
    let Parking {
        case,
        number,
        epoch,
    } = parking;
    let failing = case.failing_drains();
    let (chosen, next) = {
        let mut inner = case.inner.lock();
        if !inner.takes_turns() || inner.epoch != epoch || inner.acting != Some(number) {
            return;
        }
        // The wait's site, for the world line of a rendered case only: the
        // wait site, or for a wait for a handle's lock its switch site
        // (D-2074).
        let site = inner
            .members
            .iter()
            .filter(|_| case.render)
            .find(|member| member.number == number)
            .and_then(|member| {
                // SAFETY: the member is in the list and parked; no wake can
                // place it while the case's lock is held.
                let ctx = unsafe { member.fiber.ctx() };
                let site = wait_site(ctx).or_else(|| {
                    member
                        .turn_site
                        .map(|(op, frame)| (op, place_of(ctx, frame)))
                });
                // D-2085: a fiber whose decisions a function of std named.
                site.map(|site| scope_name(ctx).map_or(site, |name| (name.op, name.place)))
            });
        let external = case.external.load(Ordering::SeqCst);
        inner.pass_on(Passing::Wait(site), &case.time, external, failing)
    };
    go_on(shared, &case, Some(index), chosen, next);
}

/// Whether `scope` is open on `me`: on the chain of scopes from the
/// fiber's innermost open one outward.
fn open_on(me: &ExecCtx, scope: &Arc<ScopeState>) -> bool {
    let innermost = me.conc.innermost_scope();
    let mut next = innermost.as_ref();
    while let Some(open) = next {
        if Arc::ptr_eq(open, scope) {
            return true;
        }
        next = open.parent();
    }
    false
}

/// The operation and the place of `ctx`'s wait site, for the world line of
/// a pick (D-2029), or `None` for a wait with no site.
fn wait_site(ctx: &ExecCtx) -> Option<(&'static str, String)> {
    let (op, frame) = ctx.sched.wait_site()?;
    Some((op.name(), place_of(ctx, frame)))
}

/// The operation and the place of a line about a decision of `ctx`: `op`
/// and the place of `frame` on its stack, unless a function of std named the
/// fiber's decisions ([`scope_name`], D-2085).
fn decision_site(ctx: &ExecCtx, op: &'static str, frame: usize) -> (&'static str, String) {
    match scope_name(ctx) {
        Some(name) => (name.op, name.place),
        None => (op, place_of(ctx, frame)),
    }
}

/// `sys_name_scope` of `std::process` (D-2085) and `sys_case_name_scope`
/// of `std::property` (D-2198): names the innermost open scope of `me`,
/// the running fiber, by `op`, the public function that the user called,
/// at `place`, the place of the user's call: given by the kernel's caller,
/// or, when `None`, the frame that the kernel's caller published. Without
/// `opener_only` the name is that of every decision of the fibers the
/// scope is responsible for, `me` and the fibers it spawns into the scope,
/// and of their spawn places (D-2085); it shows only in world lines, so it
/// is set only in a rendered case, which spares the walk to the place. With
/// `opener_only` it names `me`'s decisions alone while the scope is its
/// innermost open one, and the spawn places of the fibers it spawns into
/// the scope ([`ScopeName::opener_only`]); it shows in deadlock lines too,
/// so it is set in every case, and a deadlock's text does not depend on
/// whether the case renders. Nothing outside a case.
fn name_scope(
    me: &ExecCtx,
    case: &CaseRef,
    op: &'static str,
    place: Option<String>,
    opener_only: bool,
) {
    if !case.render && !opener_only {
        return;
    }
    if let Some(scope) = me.conc.innermost_scope() {
        let place = place.unwrap_or_else(|| place_of(me, me.wait_frame()));
        scope.set_name(ScopeName {
            op,
            place,
            opener_only,
        });
    }
}

/// The place of the call whose published frame is `frame` on `ctx`'s stack
/// (D-856, D-2029), or `<unknown location>`.
fn place_of(ctx: &ExecCtx, frame: usize) -> String {
    if frame == 0 {
        return UNKNOWN_PLACE.to_owned();
    }
    let (low, high) = ctx.stack_bounds();
    crate::locate::locate(frame, low, high)
        .map_or_else(|| UNKNOWN_PLACE.to_owned(), |location| location.to_string())
}

/// What follows an ending that a pick recorded (D-2050, D-2058): the case's
/// scope is cancelled with no lock held, unless the scope is being
/// cancelled from outside by now, in which case a deadlock is taken back,
/// since the case drains for that cancellation with no ending recorded.
/// Only then does the turn, which the pick kept [`RESERVED`], go to the
/// first held member in spawn order, placed on worker `from` when the
/// caller is one: every member the cancellation woke is held by then, so
/// the order the walk woke them in does not show.
fn after_ending(shared: &Shared, case: &CaseSched, from: Option<usize>) {
    if case.failing_drains() {
        let mut inner = case.inner.lock();
        if matches!(inner.ending, Some(Ending::Deadlock(_))) {
            inner.ending = None;
            inner.unrecorded_prints = true;
        }
    } else {
        case.cancel_scope();
    }
    let chosen = case.inner.lock().resume();
    if let Some(chosen) = chosen {
        shared.place_runnable(chosen, from, Where::Next);
    }
}

/// What follows a pick once the case's lock is released: the member
/// chosen is placed, on worker `from` when the caller is one, and the
/// case goes on as `next` says (D-2041, D-2050, D-1836, D-2031).
///
/// A race firing that the pick chose (D-2045) fires here, with no lock
/// held and the turn [`RESERVED`], so that every member it wakes is held;
/// then the same pick decides again, among the members held by then, the
/// member whose turn ended first when the firing woke it (D-2044), and,
/// while a timer is armed, another firing. Nothing when the case no longer
/// holds the turn reserved: it dissolved meanwhile.
fn go_on(
    shared: &Shared,
    case: &CaseRef,
    from: Option<usize>,
    chosen: Option<FiberRef>,
    next: Next,
) {
    let (mut chosen, mut next) = (chosen, next);
    loop {
        if let Some(chosen) = chosen.take() {
            shared.place_runnable(chosen, from, Where::Next);
        }
        match next {
            Next::Rest => {}
            Next::Ended => after_ending(shared, case, from),
            Next::Fire(firing) => fire_and_go_on(shared, case, from, firing),
            Next::Wait { after, epoch } => arm_real_wait(shared, case, after, epoch),
            Next::Race { firing, passing } => {
                let _fired = firing.fire();
                let failing = case.failing_drains();
                let mut inner = case.inner.lock();
                if !inner.takes_turns() || inner.acting != Some(RESERVED) {
                    return;
                }
                let external = case.external.load(Ordering::SeqCst);
                (chosen, next) = inner.pass_on(passing, &case.time, external, failing);
                drop(inner);
                continue;
            }
        }
        return;
    }
}

/// Fires the case's earliest timers (D-1836, D-2045) with no lock held,
/// the turn [`RESERVED`] since [`CaseInner::idle_step`] took them, so
/// that every member a target wakes is held, as is every member the
/// system wakes meanwhile; then the turn goes to one of them, a decision
/// when they are two or more ([`CaseInner::after_firing`], D-2079,
/// D-2086). With none held the case looks again: it may fire the next
/// timers, wait in real time, be deadlocked or idle. Nothing when the case
/// dissolved meanwhile, or no longer holds the turn reserved.
fn fire_and_go_on(shared: &Shared, case: &CaseRef, from: Option<usize>, firing: Firing) {
    let mut firing = firing;
    loop {
        firing.fire();
        let failing = case.failing_drains();
        let (chosen, next) = {
            let mut inner = case.inner.lock();
            if !inner.takes_turns() || inner.acting != Some(RESERVED) {
                return;
            }
            let external = case.external.load(Ordering::SeqCst);
            inner.after_firing(&case.time, external, failing)
        };
        match (chosen, next) {
            (None, Next::Fire(again)) => firing = again,
            (chosen, next) => {
                go_on(shared, case, from, chosen, next);
                return;
            }
        }
    }
}

/// The span of a case's timer, `nanos` of the case's clock, as real time
/// (D-2031), saturated.
fn real_span(nanos: i128) -> Duration {
    Duration::from_nanos(u64::try_from(nanos.max(0)).unwrap_or(u64::MAX))
}

/// Arms D-2031's real timer for `after`, the rest of the earliest timer's
/// span (D-2069), for the idle of turn epoch `epoch`, on the runtime's
/// heap through the arm that the runtime's own waits use (G3). It is
/// armed with no case lock held, then kept on the case; when the idle has
/// ended meanwhile, it is cancelled at once.
fn arm_real_wait(shared: &Shared, case: &CaseRef, after: Duration, epoch: u64) {
    let Some(at) = Instant::now().checked_add(after) else {
        // Past `Instant`'s range: the span is longer than any wait.
        return;
    };
    let timer = shared.arm_timer_internal(
        at,
        Arc::new(RealTimer {
            case: Arc::downgrade(case.arc()),
            epoch,
        }),
    );
    let mut inner = case.inner.lock();
    if inner.takes_turns()
        && inner.acting.is_none()
        && inner.epoch == epoch
        && inner.real.timer.is_none()
    {
        inner.real.timer = Some(timer);
    } else {
        drop(inner);
        let _: bool = timer.cancel();
    }
}

/// D-2031's real timer (D-2069): when it fires, the case's earliest timers
/// fire too, but only if the case is still in the idle it was armed for,
/// the turn's epoch unchanged and no member acting; otherwise a member
/// acted meanwhile and the timer fires nothing, so the case's clock never
/// moves while a member acts.
#[derive(Debug)]
struct RealTimer {
    /// The case, held weakly, so a timer left in the heap keeps no case.
    case: Weak<CaseSched>,
    /// The turn's epoch of the idle it was armed for.
    epoch: u64,
}

impl TimerTarget for RealTimer {
    fn fire(&self) {
        let Some(case) = self.case.upgrade().map(CaseRef::new) else {
            return;
        };
        let Some(shared) = case.shared.as_ref().and_then(Weak::upgrade) else {
            return;
        };
        let firing = {
            let mut inner = case.inner.lock();
            if !inner.takes_turns()
                || inner.mode != CaseMode::Controlled
                || inner.acting.is_some()
                || inner.epoch != self.epoch
            {
                return;
            }
            let Some(firing) = case.time.take_earliest() else {
                return;
            };
            inner.real.clock_moved(&case.time);
            inner.acting = Some(RESERVED);
            inner.epoch = inner.epoch.wrapping_add(1);
            firing
        };
        fire_and_go_on(&shared, &case, current_worker(&shared), firing);
    }
}

/// The worker's step for [`AfterSwitch::HandOver`] (D-2041): `fiber`, whose
/// state is `RUNNABLE` already, is held by its case and queued nowhere,
/// and member `to` acts, placed on worker `index` after the switch.
/// Returns false, having changed nothing, when `to` is no longer held,
/// `fiber` is not the acting member, or the case no longer takes turns:
/// the worker then requeues the fiber as a plain yield, which keeps the
/// turn (the `Requeue` arm, with its pinned-yield mark).
fn handed_over(shared: &Shared, fiber: FiberRef, case: &CaseRef, to: u32, index: usize) -> bool {
    let chosen = {
        let mut inner = case.inner.lock();
        if !inner.takes_turns() {
            return false;
        }
        let acting = inner.acting;
        let target = inner
            .members
            .iter()
            .position(|member| member.number == to && member.phase == Phase::Held);
        let yielder = inner
            .members
            .iter()
            .position(|member| member.fiber == fiber && acting == Some(member.number));
        // Both are looked up before either is marked, so the fiber is held
        // only when the chosen member acts.
        let (Some(target), Some(yielder)) = (target, yielder) else {
            return false;
        };
        // Two members, since the target is held and the yielder acts.
        let Ok([target, yielder]) = inner.members.get_disjoint_mut([target, yielder]) else {
            return false;
        };
        yielder.phase = Phase::Held;
        target.phase = Phase::Acting;
        let chosen = target.fiber;
        inner.acting = Some(to);
        inner.epoch = inner.epoch.wrapping_add(1);
        chosen
    };
    shared.place_runnable(chosen, Some(index), Where::Next);
    true
}

/// The worker's step before it retires `fiber` (D-2041): under the case's
/// lock the member leaves the list, before its control block is dropped,
/// and when it was the acting one the next member is picked and placed on
/// worker `index`.
fn retiring(shared: &Shared, fiber: FiberRef, case: &CaseRef, index: usize) {
    // D-2054: a draw the member left open ends with it, so that a fiber
    // whose control block takes this address later is not read as drawing
    // (`property::release` already ended it, with the run's flag).
    if case.draws(fiber) {
        case.set_drawer(None);
    }
    let failing = case.failing_drains();
    let (chosen, next, finisher) = {
        let mut inner = case.inner.lock();
        let Some(at) = inner
            .members
            .iter()
            .position(|member| member.fiber == fiber)
        else {
            return;
        };
        let (member, finisher) = inner.leave(at);
        if !inner.takes_turns() || inner.acting != Some(member.number) {
            (None, Next::Rest, finisher)
        } else {
            let external = case.external.load(Ordering::SeqCst);
            let (chosen, next) =
                inner.pass_on(Passing::End(member.number), &case.time, external, failing);
            (chosen, next, finisher)
        }
    };
    go_on(shared, case, Some(index), chosen, next);
    // D-2051: the last member's leave wakes the finish.
    wake_finisher(finisher);
}

/// [`InTurnWait::begin`] in a case: marks `me`, the running fiber, as
/// waiting inside its turn, if it is the acting member of a case that
/// takes turns (D-1841, D-2065).
fn in_turn_begin(me: &ExecCtx, case: CaseRef) -> Option<InTurnWait> {
    let fiber = FiberRef::from_ctx(me);
    {
        let mut inner = case.inner.lock();
        if !inner.takes_turns() {
            return None;
        }
        let acting = inner.acting;
        let member = inner.member_mut(fiber)?;
        if member.phase != Phase::Acting || acting != Some(member.number) {
            return None;
        }
        member.phase = Phase::InTurn;
    }
    Some(InTurnWait { case, fiber })
}

/// [`InTurnWait`]'s drop: the member acts again.
fn in_turn_end(wait: &InTurnWait) {
    let mut inner = wait.case.inner.lock();
    if let Some(member) = inner.member_mut(wait.fiber)
        && member.phase == Phase::InTurn
    {
        member.phase = Phase::Acting;
    }
}

/// [`SwitchSite::begin`] in a case (D-2065, D-2074): publishes the switch
/// site of `me`, the running fiber, if its case takes turns.
fn switch_site_begin(me: &ExecCtx, case: CaseRef) -> Option<SwitchSite> {
    let fiber = FiberRef::from_ctx(me);
    let frame = me.wait_frame();
    {
        let mut inner = case.inner.lock();
        if !inner.takes_turns() {
            return None;
        }
        let member = inner.member_mut(fiber)?;
        let op = member.last_op?;
        member.turn_site = Some((op, frame));
    }
    Some(SwitchSite { case, fiber })
}

/// [`SwitchSite`]'s drop: the member's switch site is cleared.
fn switch_site_end(site: &SwitchSite) {
    let mut inner = site.case.inner.lock();
    if let Some(member) = inner.member_mut(site.fiber) {
        member.turn_site = None;
    }
}

impl CaseSched {
    /// Arms `target` on the case's heap (D-1836), to fire when the case's
    /// clock reaches its reading now plus the span `(seconds, nanoseconds)`
    /// as std passes it (D-652, D-682): `time::sleep` and a timed scope.
    /// A span of zero or less, or past D-891's cap, arms nothing and gives
    /// `None` (D-1058). `op` is the operation that armed it, for the
    /// report (D-2029). Armed entries count in no domain.
    fn arm_after(
        &self,
        seconds: i64,
        nanoseconds: i64,
        target: Arc<dyn TimerTarget>,
        op: WaitOp,
    ) -> Option<TimerHandle> {
        self.time
            .arm_after(span_nanos(seconds, nanoseconds), target, TimerSite { op })
    }

    /// As [`CaseSched::arm_after`] for a span of `nanos` that ends, from 1
    /// to D-891's cap: a select's timer arm (D-673, D-891). A span of zero
    /// or less arms nothing.
    fn arm_nanos(
        &self,
        nanos: i128,
        target: Arc<dyn TimerTarget>,
        op: WaitOp,
    ) -> Option<TimerHandle> {
        if nanos <= 0 {
            return None;
        }
        self.time
            .arm_after(Span::Nanos(nanos), target, TimerSite { op })
    }

    /// Arms `target` on the case's heap at the case's clock now: a timed
    /// scope whose limit has passed, a deadline of now (D-652), which fires
    /// at the case's next idle.
    fn arm_now(&self, target: Arc<dyn TimerTarget>, op: WaitOp) -> TimerHandle {
        self.time.arm_now(target, TimerSite { op })
    }

    /// The case's clock as the system's wall clock (D-1836): the whole
    /// seconds since the Unix epoch and the nanoseconds after them, from
    /// 2000-01-01T00:00:00Z at its origin.
    fn wall(&self) -> (i64, i64) {
        self.time.wall()
    }

    /// The case's clock as the system's monotonic clock (D-1836): from
    /// `instant::from_origin(duration::zero)` at its origin.
    fn monotonic(&self) -> (i64, i64) {
        self.time.monotonic()
    }

    /// A world choice of the case's network among `candidates` at the
    /// decision point `op` of `me`, the running fiber, with its world
    /// line ([`CaseInner::network_choice`]): the choice, 0 when the case
    /// takes no turns any more (D-2051), drains (D-2050, D-2058), or when
    /// `me` is not its acting member, so that only the fiber that holds the
    /// turn records a choice. Under the case's lock; the caller holds no
    /// lock of the network (D-2222).
    fn network_choice(
        &self,
        me: &ExecCtx,
        candidates: usize,
        op: &'static str,
        line: impl FnOnce(usize, &str, &str) -> String,
    ) -> usize {
        if candidates < 2 {
            return 0;
        }
        let failing = self.failing_drains();
        let mut inner = self.inner.lock();
        if !inner.takes_turns() {
            return 0;
        }
        if failing {
            inner.drain_failing();
        }
        let acting = inner.acting;
        let fiber = FiberRef::from_ctx(me);
        if inner
            .member_mut(fiber)
            .is_none_or(|member| acting != Some(member.number))
        {
            return 0;
        }
        inner.network_choice(me, candidates, op, line)
    }

    /// A fault of the case's network among `candidates`, as
    /// [`CaseSched::network_choice`] makes a world choice: a refusal, a reset
    /// or a piece's delay (D-1843, D-2220). 0, no fault, and nothing
    /// recorded when the case does not draw faults: `with_network_faults` was
    /// not in force when its property started, so a token recorded without
    /// it replays unchanged. Under the case's lock; the caller holds no lock
    /// of the network (D-2222).
    fn fault_choice(
        &self,
        me: &ExecCtx,
        candidates: usize,
        op: &'static str,
        line: impl FnOnce(usize, &str, &str) -> String,
    ) -> usize {
        if !self.faults {
            return 0;
        }
        self.network_choice(me, candidates, op, line)
    }
}

/// [`case_hooks::decide_here`] and [`case_hooks::decide_yield`] in a case,
/// through the table (D-2092).
///
/// Under `with_timer_races` firing the earliest timers is the last
/// candidate, after `me` at a yield too (D-2045): when it is chosen, the
/// timers fire with no lock held while `me` keeps the turn, so every
/// member they wake is held, and the decision is then taken again, counted
/// again. A decision inside a draw has `me` as its only candidate
/// (D-2054), so no timer fires early there.
fn decide_cold(me: &ExecCtx, case: CaseRef, op: &'static str, order: Order) -> bool {
    let fiber = FiberRef::from_ctx(me);
    let alone = case.draws(fiber);
    let (target, ended) = loop {
        let failing = case.failing_drains();
        let mut inner = case.inner.lock();
        if !inner.takes_turns() {
            return false;
        }
        if failing {
            inner.drain_failing();
        }
        let acting = inner.acting;
        let Some(mine) = inner
            .member_mut(fiber)
            .map(|member| {
                // D-2074: the operation of a wait for a handle's lock that
                // the kernel may reach after this decision.
                member.last_op = Some(op);
                member.number
            })
            .filter(|&mine| acting == Some(mine))
        else {
            return false;
        };
        let held = if alone { 0 } else { inner.held_count() };
        let race = !alone && inner.races_now(&case.time);
        let fiber_candidates = held.saturating_add(1);
        let decided = inner.decide(fiber_candidates.saturating_add(usize::from(race)));
        if race && !decided.ended && decided.choice == fiber_candidates {
            let place = case
                .render
                .then(|| decision_site(me, op, me.wait_frame()).1);
            if let Some(firing) = inner.race_firing(&case.time, place.as_deref().map(|p| (p, ""))) {
                drop(inner);
                let _fired = firing.fire();
                continue;
            }
            // No timer is armed any more: `me` goes on.
            break (None, false);
        }
        // The candidate chosen: `me` first and the held ones after it, or
        // the held ones first and `me` last at a yield.
        let held_index = match order {
            Order::Stay => decided.choice.checked_sub(1),
            Order::Yield => (decided.choice < held).then_some(decided.choice),
        };
        let target = held_index
            .and_then(|n| inner.nth_held(n))
            .and_then(|index| inner.members.get(index))
            .map(|member| member.number);
        if decided.recorded && decided.choice != 0 && case.render {
            let acts = inner.acts(target.unwrap_or(mine));
            let (op, place) = decision_site(me, op, me.wait_frame());
            inner
                .walk
                .lines
                .push(format!("  switch at {place} in {op}: {acts}\n"));
        }
        break (target, decided.ended);
    };
    if ended {
        case.cancel_scope();
    }
    drop(case);
    let Some(to) = target else {
        return false;
    };
    park(me, AfterSwitch::HandOver(to));
    true
}

/// [`case_hooks::decide_arm`] in a case, through the table (D-2092): an
/// index into `ready`, 0 while the case drains and for a single arm.
fn decide_arm(me: &ExecCtx, case: &CaseRef, ready: &[usize], arms: usize) -> usize {
    let failing = case.failing_drains();
    let mut inner = case.inner.lock();
    if !inner.takes_turns() {
        return 0;
    }
    if failing {
        inner.drain_failing();
    }
    let decided = inner.choose(ready.len());
    if decided.recorded && decided.choice != 0 && case.render {
        let arm = ready
            .get(decided.choice)
            .map_or(0, |&arm| arm.saturating_add(1));
        let (_, place) = decision_site(me, "selector::select", me.wait_frame());
        inner
            .walk
            .lines
            .push(format!("  select at {place}: arm {arm} of {arms}\n"));
    }
    decided.choice
}

/// Passes the turn of `me`, the acting member of a case that takes turns,
/// to another member the case holds, as a decision that picks another
/// member does (D-2041, D-2033), for the tests that spin on another member
/// (`testing::yield_turn`): `me` parks with [`AfterSwitch::HandOver`]
/// and runs again once the turn comes back. The member chosen is the next
/// held one after `me` in spawn order, wrapping around, so that fibers
/// that spin on it all make progress; no decision is taken or counted.
/// Returns false, doing nothing, when no other member is held or `me` is
/// not the acting member of such a case.
#[cfg(test)]
pub(crate) fn pass_turn(me: &ExecCtx) -> bool {
    let Some(case) = case_hooks::of(me) else {
        return false;
    };
    let to = {
        let inner = case.inner.lock();
        if !inner.takes_turns() {
            return false;
        }
        let fiber = FiberRef::from_ctx(me);
        let mine = inner
            .members
            .iter()
            .find(|member| member.fiber == fiber)
            .map(|member| member.number);
        let Some(mine) = mine.filter(|&mine| inner.acting == Some(mine)) else {
            return false;
        };
        let held = |member: &&Member| member.phase == Phase::Held && member.fiber != fiber;
        inner
            .members
            .iter()
            .filter(held)
            .find(|member| member.number > mine)
            .or_else(|| inner.members.iter().find(held))
            .map(|member| member.number)
    };
    drop(case);
    let Some(to) = to else {
        return false;
    };
    park(me, AfterSwitch::HandOver(to));
    true
}

/// What the tests read of a case: its members' numbers and phases in
/// order, the acting member, the mode, the world, whether its scope is
/// recorded and whether it has closed.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) members: Vec<(u32, Phase)>,
    pub(crate) acting: Option<u32>,
    pub(crate) mode: CaseMode,
    pub(crate) world: World,
    pub(crate) entered: bool,
    pub(crate) closed: bool,
}

#[cfg(test)]
impl CaseSched {
    /// What the tests read of the case.
    pub(crate) fn seen(&self) -> Seen {
        let entered = self.scope.lock().is_some();
        let inner = self.inner.lock();
        Seen {
            members: inner
                .members
                .iter()
                .map(|member| (member.number, member.phase))
                .collect(),
            acting: inner.acting,
            mode: inner.mode,
            world: inner.world.clone(),
            entered,
            closed: inner.closed,
        }
    }

    /// How the case's finish waited for its members.
    pub(crate) fn finish_seen(&self) -> FinishSeen {
        *self.finish_seen.lock()
    }

    /// The scope the case recorded, if it holds one.
    pub(crate) fn scope(&self) -> Option<Arc<ScopeState>> {
        self.scope.lock().clone()
    }

    /// A decision among `candidates` taken by no fiber, as a kernel's
    /// would be (D-2037, D-2046, D-2047): the choice. One that ends the
    /// case by the limit cancels its scope, as a kernel's does.
    pub(crate) fn decide_now(&self, candidates: usize) -> usize {
        let decided = self.inner.lock().decide(candidates);
        if decided.ended {
            self.cancel_scope();
        }
        decided.choice
    }

    /// Drains the case with no ending, as a cancellation from outside it
    /// does (D-2058).
    pub(crate) fn drain_now(&self) {
        self.inner.lock().drain();
    }

    /// Records `ending` as a pick would, and cancels the scope when it was
    /// the first ending.
    pub(crate) fn end_now(&self, ending: Ending) -> bool {
        let ended = self.inner.lock().end_with(ending);
        if ended {
            self.cancel_scope();
        }
        ended
    }

    /// The world choices recorded so far, and the decisions counted.
    pub(crate) fn walked(&self) -> (Vec<i64>, u64) {
        let inner = self.inner.lock();
        (inner.walk.record.clone(), inner.walk.decisions)
    }
    /// The members that wait on the system now.
    pub(crate) fn external_waits(&self) -> usize {
        self.external.load(Ordering::SeqCst)
    }

    /// Whether the case holds its open-case token.
    pub(crate) fn holds_token(&self) -> bool {
        self.inner.lock().token.is_some()
    }

    /// The case's clock, in nanoseconds since its origin (D-1836).
    pub(crate) fn clock(&self) -> i128 {
        self.time.now()
    }

    /// The case's timers that are pending (D-1836).
    pub(crate) fn timers_pending(&self) -> usize {
        self.time.pending()
    }

    /// Dissolves the case now, as the finish's fallback does (D-2051): it
    /// holds no member any more, and the members it held are placed, from
    /// `me`'s worker; the fibers then run in parallel, and its decisions
    /// choose nothing.
    pub(crate) fn dissolve_now(&self, me: &ExecCtx) {
        let held = self.inner.lock().dissolve();
        let Some(shared) = me.sched.runtime() else {
            return;
        };
        let from = current_worker(shared);
        for fiber in held {
            shared.place_runnable(fiber, from, Where::Local);
        }
    }
}
