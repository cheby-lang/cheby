//! Tests of the listeners and connections of a case's simulated network
//! (D-1842, D-1186, D-1838, D-1000, D-2219, D-2222, D-2223, D-2225): hosts
//! and ports, address in use, the wildcard, refusals, the backlog and its
//! waiting connects, the FIFO of accepts, closes and finalizers, and the
//! data: reads, writes that wait at 64 KiB, the turn of writes and
//! `shutdown_write`, resets, cancelled reads and writes, and a dissolved
//! case's pipes; and what a case draws (D-1843, D-2217, D-2224): read sizes
//! and piece counts, replayed, and none in a dissolved or draining case, for
//! a write that fails at once or is cancelled in the FIFO of writers, or for
//! a fiber outside the case; and the drains and the finish's fallback while
//! fibers wait in every kind of wait of the network (D-2050, D-2051,
//! D-2058), which leave no waiter in the simulation.
//!
//! Tests whose names start `case_net_pure_` drive [`CaseNet`] alone, with
//! no runtime and no fiber, so Miri can run them. The others open a case as
//! std's runner does, on a root of a runtime, and call the table's
//! `net_listen` and `net_connect` and the trait objects they make, as the
//! kernels of `std::net` do (`net_tests` drives the kernels themselves).
//! Their waits are bounded by `testing::hang` (D-872).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::{
    BACKLOG, CaseNet, CaseRef, DELAYS, Flow, Host, KIND_CONNECTION_RESET, MOST_PIECES, Put, Queue,
    Side, even_pieces,
};
use crate::abi::Word;
use crate::alloc::Domain;
use crate::ctx::ExecCtx;
use crate::entry::EntryOutcome;
use crate::fiber_ops::cancel::{self, Cancelled};
use crate::fiber_ops::detached_tests::{
    self, close_scope, detach, open_scope, release, root_outcome, spawn_into, unwinding,
    yield_until,
};
use crate::fiber_ops::scope::cheby_fiber_take_failure;
use crate::net::{
    BLOCK, CaseConnection, CaseListener, KIND_ADDRESS_IN_USE, KIND_CLOSED, KIND_CONNECTION_REFUSED,
    NetError, cheby_net_sys_accept, cheby_net_sys_connect, cheby_net_sys_listen,
    cheby_net_sys_local_port, cheby_net_sys_read_bytes, cheby_net_sys_write_bytes,
};
use crate::property::tests::in_a_case;
use crate::property::{self, Mode};
use crate::sched::case::{CaseMode, Ending, Phase};
use crate::sched::{DetachedGroup, Runtime, WaitOp, case_hooks, testing};
use crate::unwind::guard::guarded;
use crate::unwind::raise::raise_cancel;
use crate::{rc, values};

/// What the members of a test record: their operation and how it ended.
type Ends = Arc<Mutex<Vec<(&'static str, Result<(), i64>)>>>;

/// The worker counts of the tests that run members.
const THREADS: [usize; 2] = [1, 4];

/// The kind of a failure, or `Ok(())`.
fn kind<T>(result: &Result<T, NetError>) -> Result<(), i64> {
    result.as_ref().map(|_| ()).map_err(|error| error.kind)
}

/// The port of a new listener, or the kind of its failure.
fn port_of(made: Result<(u64, u16), NetError>) -> Result<u16, i64> {
    made.map(|(_, port)| port).map_err(|error| error.kind)
}

/// The number that the field `field` of `shown`, a `Debug` text, holds.
fn shown_number(shown: &str, field: &str) -> u64 {
    let after = shown
        .split(&format!("{field}: "))
        .nth(1)
        .expect("the field is shown");
    after
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|digits| digits.parse().ok())
        .expect("the field holds a number")
}

/// The number of the connection that `end` is an end of, read from its
/// `Debug`, the one thing the trait object shows of it.
fn number(end: &dyn CaseConnection) -> u64 {
    shown_number(&format!("{end:?}"), "pair")
}

/// The number of the entry of `listener`, read from its `Debug`.
fn listener_number(listener: &dyn CaseListener) -> u64 {
    shown_number(&format!("{listener:?}"), "id")
}

/// The running fiber's context pointer, as kernels take it.
fn ctx_of(me: &ExecCtx) -> *mut ExecCtx {
    std::ptr::from_ref(me).cast_mut()
}

/// Raises the cancellation that a wait gave back, as a kernel of
/// `std::net` does with its `Cancelled` (`net::outcome`): the fiber is
/// unwinding afterwards.
fn raise(me: &ExecCtx) {
    let ctx = ctx_of(me);
    let _: Word = guarded(Some(ctx), || raise_cancel(Some(ctx)));
    assert!(unwinding(me), "the cancellation was not raised");
}

/// The case of the running fiber.
fn case_of(me: &ExecCtx) -> CaseRef {
    property::case_ref(me).expect("the fiber is in a case")
}

/// A listener of `case` on `host` and `port`, which must open.
fn listening(me: &ExecCtx, case: &CaseRef, host: &str, port: i64) -> Arc<dyn CaseListener> {
    Arc::from(
        case.net_listen(me, host, port)
            .expect("the listener opened"),
    )
}

/// A connection of `case` to `host` and `port`, which must complete.
fn connected(me: &ExecCtx, case: &CaseRef, host: &str, port: u16) -> Box<dyn CaseConnection> {
    case.net_connect(me, host, i64::from(port))
        .expect("the connect was not cancelled")
        .expect("the connect completed")
}

/// How many fibers wait in the FIFO `queue` of any listener of `case`.
fn waiting(case: &CaseRef, queue: Queue) -> usize {
    let mut net = case.net.lock();
    net.listeners
        .values_mut()
        .map(|listening| listening.queue(queue).len())
        .sum()
}

/// How many connections the listeners of `case` hold unaccepted.
fn unaccepted(case: &CaseRef) -> usize {
    case.net
        .lock()
        .listeners
        .values()
        .map(|listening| listening.backlog.len())
        .sum()
}

/// How many connections of `case` have an end that is held.
fn pairs(case: &CaseRef) -> usize {
    case.net.lock().pairs.len()
}

/// Spawns into `scope` a member that runs `wait`, records whether it gave
/// back `Cancelled`, and then raises that cancellation, as a kernel does.
fn member<T>(
    me: &ExecCtx,
    scope: Word,
    wait: impl FnOnce(&ExecCtx) -> Result<T, Cancelled> + Send + 'static,
) -> Arc<Mutex<Option<bool>>> {
    let cancelled: Arc<Mutex<Option<bool>>> = Arc::default();
    let seen = Arc::clone(&cancelled);
    release(spawn_into(me, scope, move |fiber| {
        let was = wait(fiber).is_err();
        *seen.lock() = Some(was);
        if was {
            raise(fiber);
        }
        0
    }));
    cancelled
}

/// Runs `body` in a faithful case on a root of a runtime of `threads`
/// workers, which must return; the runtime is shut down and every object
/// freed afterwards. The case replays no world choices, leniently, so each
/// of its choices is 0, the faithful one: a read takes all it may and a
/// write is one piece (D-2224), and the reads and writes of these tests are
/// exact.
fn on_a_root(threads: usize, body: impl FnOnce(&ExecCtx) + Send + 'static) {
    on_a_root_in(threads, Mode::Lenient, Vec::new(), false, move |me| {
        body(me);
        0
    });
}

/// Runs `body` in a case of `mode` that replays the world choices
/// `world` and renders when `render`, on a root of a runtime of
/// `threads` workers, as [`on_a_root`] does; then ends the case and gives
/// back what `body` returned, the case's status bits (`property::status`),
/// its world record, its world lines and the decisions it counted.
fn on_a_root_in(
    threads: usize,
    mode: Mode,
    world: Vec<i64>,
    render: bool,
    body: impl FnOnce(&ExecCtx) -> i64 + Send + 'static,
) -> Walked {
    let runtime = testing::tuned(threads, false, true);
    let domain = Domain::new();
    let walked = walked_on(&runtime, &domain, mode, world, render, false, body);
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    walked
}

/// [`on_a_root_in`] with `with_network_faults` in force (D-2220): a
/// rendered case of `mode` that replays `world` on one worker.
fn with_faults(
    mode: Mode,
    world: Vec<i64>,
    body: impl FnOnce(&ExecCtx) -> i64 + Send + 'static,
) -> Walked {
    let runtime = testing::tuned(1, false, true);
    let domain = Domain::new();
    let walked = walked_on(&runtime, &domain, mode, world, true, true, body);
    runtime.shutdown();
    assert_eq!(domain.live_objects(), 0);
    walked
}

/// [`on_a_root_in`] on a root of `runtime` with objects in `domain`,
/// which the caller shuts down and checks, with `with_network_faults` in
/// force when `faults`: what the case gives back, once the root has
/// returned.
fn walked_on(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    mode: Mode,
    world: Vec<i64>,
    render: bool,
    faults: bool,
    body: impl FnOnce(&ExecCtx) -> i64 + Send + 'static,
) -> Walked {
    let seen: Arc<Mutex<Option<Walked>>> = Arc::default();
    let kept = Arc::clone(&seen);
    let outcome = root_outcome(runtime, domain, move |me| {
        assert!(property::start(me) > 0, "the property did not start");
        let flags = property::CaseFlags {
            render,
            keep_output: true,
            races: false,
            faults,
        };
        property::begin_case(me, mode, Vec::new(), world, 0, flags);
        let (_, before) = case_of(me).walked();
        let value = body(me);
        let (_, after) = case_of(me).walked();
        let status = property::end_case(me);
        *kept.lock() = Some(Walked {
            value,
            status,
            world: property::last_world(me),
            lines: property::last_world_lines(me),
            decisions: after.saturating_sub(before),
        });
        property::end(me);
        0
    });
    assert_eq!(outcome, EntryOutcome::Returned(0));
    let walked = seen.lock().take();
    walked.expect("the case ended")
}

/// What [`on_a_root_in`] gives back of its case.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Walked {
    /// What the body returned.
    value: i64,
    /// The status bits of the case's end (`property::status`).
    status: i64,
    /// The world choices it recorded.
    world: Vec<i64>,
    /// Its world lines.
    lines: String,
    /// The decisions it counted while the body ran.
    decisions: u64,
}

/// One case on a root of `runtime` with objects in `domain`, which the
/// caller shuts down and checks, whose `body` runs in the case's scope, as
/// std's runner opens it, and must be cut off by an ending of the case: the
/// status that `sys_case_end` gave and the text of the ending.
fn ended_case(
    runtime: &Runtime,
    domain: &Arc<Domain>,
    body: impl FnOnce(&ExecCtx) + Send + 'static,
) -> (i64, String) {
    let group = DetachedGroup::new();
    let config = detached_tests::config(domain);
    let seen: Arc<Mutex<Option<(i64, String)>>> = Arc::default();
    let kept = Arc::clone(&seen);
    let outcome = testing::start_root_in(runtime, &config, &group, move |me| {
        assert!(property::start(me) > 0);
        property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
        let scope = open_scope(me);
        property::enter_case(me);
        body(me);
        // The ending cancelled the case's scope, its own target with no
        // first cause, so the scope fails (D-2050); its failure is let go.
        assert!(!close_scope(me, scope), "the cancelled case's scope fails");
        // SAFETY: the running fiber's context, right after a failed close.
        release(unsafe { cheby_fiber_take_failure(ctx_of(me)) });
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

/// D-1842, D-2225, D-2228: names compare without ASCII case and IP
/// literals as addresses in their canonical form; `localhost`,
/// `127.0.0.1`, `::1` and the IPv4-mapped `::ffff:127.0.0.1` are one
/// host, and `0.0.0.0`, `::` and `::ffff:0.0.0.0` one wildcard. Every
/// other spelling is a name, compared literally apart from ASCII case, so
/// `localhost.`, `127.1` and `[::1]` are names of their own.
#[test]
fn case_net_pure_hosts_compare_as_names_and_addresses() {
    for loopback in ["localhost", "LocalHost", "127.0.0.1", "::1", "0:0::1"] {
        assert_eq!(Host::of(loopback), Host::Loopback, "{loopback}");
    }
    for any in ["0.0.0.0", "::", "0:0:0:0:0:0:0:0"] {
        assert_eq!(Host::of(any), Host::Any, "{any}");
    }
    assert_eq!(Host::of("Example.COM"), Host::of("example.com"));
    assert_ne!(Host::of("example.com"), Host::of("example.org"));
    assert_eq!(Host::of("2001:db8::1"), Host::of("2001:DB8:0:0::1"));
    assert_ne!(Host::of("127.0.0.2"), Host::Loopback);
    assert_ne!(Host::of("10.0.0.1"), Host::of("10.0.0.2"));
    assert_ne!(Host::of("localhost.example"), Host::Loopback);
    // D-2228: an IPv4-mapped IPv6 literal is its IPv4 address.
    for mapped in ["::ffff:127.0.0.1", "::FFFF:7f00:1"] {
        assert_eq!(Host::of(mapped), Host::Loopback, "{mapped}");
    }
    assert_eq!(Host::of("::ffff:0.0.0.0"), Host::Any);
    assert_eq!(Host::of("::ffff:10.0.0.1"), Host::of("10.0.0.1"));
    assert_ne!(Host::of("::ffff:10.0.0.1"), Host::of("10.0.0.2"));
    // D-2228: other spellings are names, apart from ASCII case only.
    assert_eq!(
        Host::of("localhost."),
        Host::Name(String::from("localhost."))
    );
    assert_eq!(Host::of("LocalHost."), Host::of("localhost."));
    assert_eq!(Host::of("127.1"), Host::Name(String::from("127.1")));
    assert_eq!(Host::of("[::1]"), Host::Name(String::from("[::1]")));
    for name in ["localhost.", "127.1", "[::1]"] {
        assert_ne!(Host::of(name), Host::Loopback, "{name}");
    }
}

/// D-1842, D-2225: port 0 counts from 49152, never gives a port twice and
/// skips a port that a listener on any host holds; an explicit port is
/// taken as it is.
#[test]
fn case_net_pure_port_zero_counts_from_49152_and_skips_held_ports() {
    let mut net = CaseNet::default();
    assert_eq!(port_of(net.bind(Host::Loopback, 0)), Ok(49_152));
    assert_eq!(port_of(net.bind(Host::of("a.test"), 49_154)), Ok(49_154));
    assert_eq!(port_of(net.bind(Host::Loopback, 0)), Ok(49_153));
    assert_eq!(port_of(net.bind(Host::of("b.test"), 0)), Ok(49_155));
    // A closed port is not given again by the counter.
    let (first, _) = net.bind(Host::of("c.test"), 0).unwrap();
    assert!(net.close_listener(first).unwrap().is_empty());
    assert_eq!(port_of(net.bind(Host::of("c.test"), 0)), Ok(49_157));
}

/// D-2225: past 65535 port 0 is address in use, and an explicit port
/// still works.
#[test]
fn case_net_pure_port_zero_ends_past_65535() {
    let mut net = CaseNet {
        next_port: 65_535,
        ..CaseNet::default()
    };
    assert_eq!(port_of(net.bind(Host::Loopback, 0)), Ok(65_535));
    assert_eq!(
        port_of(net.bind(Host::Loopback, 0)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(
        port_of(net.bind(Host::Loopback, 0)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(port_of(net.bind(Host::Loopback, 65_534)), Ok(65_534));
}

/// D-1842, D-2219: address in use per host and port; a wildcard and any
/// other listener on one port are address in use, in either order.
#[test]
fn case_net_pure_address_in_use_per_host_and_port() {
    let mut net = CaseNet::default();
    assert_eq!(port_of(net.bind(Host::Loopback, 80)), Ok(80));
    assert_eq!(
        port_of(net.bind(Host::of("::1"), 80)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(port_of(net.bind(Host::of("example.com"), 80)), Ok(80));
    assert_eq!(
        port_of(net.bind(Host::of("EXAMPLE.com"), 80)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(port_of(net.bind(Host::Loopback, 81)), Ok(81));
    assert_eq!(port_of(net.bind(Host::Any, 80)), Err(KIND_ADDRESS_IN_USE));
    assert_eq!(port_of(net.bind(Host::of("0.0.0.0"), 82)), Ok(82));
    assert_eq!(
        port_of(net.bind(Host::of("::"), 82)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(
        port_of(net.bind(Host::Loopback, 82)),
        Err(KIND_ADDRESS_IN_USE)
    );
    assert_eq!(
        port_of(net.bind(Host::of("example.com"), 82)),
        Err(KIND_ADDRESS_IN_USE)
    );
}

/// D-1842, D-2228: a connect reaches the listener on its host, else a
/// wildcard on its port, and no other. A connect to the wildcard reaches
/// only a listener on the wildcard, and a name that is no canonical
/// address, such as `localhost.`, `127.1` or `[::1]`, reaches no
/// listener of the local host; an IPv4-mapped address does.
#[test]
fn case_net_pure_a_connect_finds_its_host_then_the_wildcard() {
    let mut net = CaseNet::default();
    let (loopback, _) = net.bind(Host::Loopback, 80).unwrap();
    let (any, _) = net.bind(Host::Any, 90).unwrap();
    assert_eq!(net.find(&Host::of("127.0.0.1"), 80), Some(loopback));
    assert_eq!(net.find(&Host::of("example.com"), 80), None);
    assert_eq!(net.find(&Host::Loopback, 81), None);
    assert_eq!(net.find(&Host::of("example.com"), 90), Some(any));
    assert_eq!(net.find(&Host::of("::1"), 90), Some(any));
    // D-2228: the spellings of the local host.
    assert_eq!(net.find(&Host::of("::ffff:127.0.0.1"), 80), Some(loopback));
    for name in ["localhost.", "127.1", "[::1]"] {
        assert_eq!(net.find(&Host::of(name), 80), None, "{name}");
        assert_eq!(net.find(&Host::of(name), 90), Some(any), "{name}");
    }
    // D-2228: a connect to the wildcard reaches a listener on it only.
    for wildcard in ["0.0.0.0", "::", "::ffff:0.0.0.0"] {
        assert_eq!(net.find(&Host::of(wildcard), 80), None, "{wildcard}");
        assert_eq!(net.find(&Host::of(wildcard), 90), Some(any), "{wildcard}");
    }
}

/// D-2219, D-2225: the backlog holds 128 connections, each with both ends
/// held, and a connect past them changes nothing; a close resets the
/// unaccepted, frees the host and port, which an explicit listen may take
/// again, and a second close is kind 12.
#[test]
fn case_net_pure_the_backlog_holds_128_and_a_close_resets_it() {
    let mut net = CaseNet::default();
    let (listener, _) = net.bind(Host::Loopback, 80).unwrap();
    for _ in 0..BACKLOG {
        let (_, taker) = net.arrive(listener).unwrap();
        assert!(taker.is_none());
    }
    assert!(net.arrive(listener).is_none(), "the backlog is full");
    assert_eq!(net.pairs.len(), BACKLOG);
    assert!(
        net.pairs
            .values()
            .all(|pair| pair.client.held && pair.server.held)
    );
    // An accept's take frees a place, and no connect waits for it.
    let (taken, refill) = net.take(listener).unwrap();
    assert!(refill.is_none());
    assert_eq!(net.listeners[&listener].backlog.len(), BACKLOG - 1);
    assert!(net.close_listener(listener).unwrap().is_empty());
    assert_eq!(
        net.find(&Host::Loopback, 80),
        None,
        "a closed listener refuses"
    );
    for (id, pair) in &net.pairs {
        if *id == taken {
            assert!(
                !pair.server.closed && !pair.client.reset,
                "the accepted one stays"
            );
        } else {
            assert!(pair.server.closed && !pair.server.held && pair.client.reset);
        }
    }
    assert_eq!(
        net.close_listener(listener)
            .map(|woken| woken.len())
            .map_err(|error| error.kind),
        Err(KIND_CLOSED)
    );
    assert_eq!(port_of(net.bind(Host::Loopback, 80)), Ok(80));
}

/// D-1842, D-1186, D-2225: in a case, a listen on port 0 takes 49152 and
/// then 49153; a connect completes before any accept, to the listener of
/// its host, whatever the case of the name or the spelling of the address,
/// or to a wildcard; with no listener it is refused. The accept then gives
/// the other end of that connection.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_listens_and_connects_in_a_case() {
    on_a_root(1, |me| {
        let case = case_of(me);
        let first = listening(me, &case, "127.0.0.1", 0);
        let second = listening(me, &case, "LOCALHOST", 0);
        assert_eq!((first.port(), second.port()), (49_152, 49_153));
        let to_first = connected(me, &case, "0:0::1", 49_152);
        let to_second = connected(me, &case, "localhost", 49_153);
        let refused = case.net_connect(me, "127.0.0.1", 1).unwrap();
        assert_eq!(kind(&refused), Err(KIND_CONNECTION_REFUSED));
        let named = listening(me, &case, "Example.COM", 8000);
        let to_named = connected(me, &case, "example.com", 8000);
        assert_eq!(
            kind(&case.net_connect(me, "example.org", 8000).unwrap()),
            Err(KIND_CONNECTION_REFUSED)
        );
        let wildcard = listening(me, &case, "0.0.0.0", 7000);
        assert_eq!(
            kind(&case.net_listen(me, "::", 7000)),
            Err(KIND_ADDRESS_IN_USE)
        );
        assert_eq!(
            kind(&case.net_listen(me, "localhost", 7000)),
            Err(KIND_ADDRESS_IN_USE)
        );
        let to_wildcard = connected(me, &case, "anything.test", 7000);
        for (listener, client) in [
            (&first, &to_first),
            (&second, &to_second),
            (&named, &to_named),
            (&wildcard, &to_wildcard),
        ] {
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&**client));
        }
    });
}

/// D-2225: an accept takes the backlog in FIFO order.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_accepts_take_the_backlog_in_order() {
    on_a_root(1, |me| {
        let case = case_of(me);
        let listener = listening(me, &case, "localhost", 0);
        let clients: Vec<_> = (0..3)
            .map(|_| connected(me, &case, "localhost", listener.port()))
            .collect();
        assert_eq!(unaccepted(&case), 3);
        for client in &clients {
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&**client));
        }
        assert_eq!(unaccepted(&case), 0);
    });
}

/// D-2223, D-2225: accepts that wait on an empty backlog are served in the
/// order they began to wait, each connect handing its connection to the
/// first of them.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_waiting_accepts_are_served_in_order() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let order: Arc<Mutex<Vec<(usize, u64)>>> = Arc::default();
            let scope = open_scope(me);
            for member in 0..2 {
                let (listener, order) = (Arc::clone(&listener), Arc::clone(&order));
                release(spawn_into(me, scope, move |fiber| {
                    let server = listener.accept(fiber).unwrap().unwrap();
                    order.lock().push((member, number(&*server)));
                    0
                }));
                yield_until(me, || waiting(&case, Queue::Accepts) == member + 1);
            }
            let clients: Vec<_> = (0..2)
                .map(|_| connected(me, &case, "localhost", listener.port()))
                .collect();
            assert_eq!(unaccepted(&case), 0, "the waiting accepts took them");
            assert!(close_scope(me, scope));
            let mut order = order.lock().clone();
            order.sort_unstable();
            assert_eq!(
                order,
                [(0, number(&*clients[0])), (1, number(&*clients[1]))]
            );
        });
    }
}

/// D-2219, D-2223: with 128 connections unaccepted a connect waits in the
/// listener's FIFO, and the next accept completes it into the backlog, so
/// that its connection is accepted after the 128 before it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_the_129th_connect_waits_for_an_accept() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let port = listener.port();
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", port))
                .collect();
            let made: Arc<Mutex<Option<u64>>> = Arc::default();
            let scope = open_scope(me);
            let kept = Arc::clone(&made);
            release(spawn_into(me, scope, move |fiber| {
                let client = connected(fiber, &case_of(fiber), "localhost", port);
                *kept.lock() = Some(number(&*client));
                0
            }));
            yield_until(me, || waiting(&case, Queue::Connects) == 1);
            assert_eq!(unaccepted(&case), BACKLOG);
            assert_eq!(*made.lock(), None, "the connect waits");
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&*clients[0]));
            assert_eq!(waiting(&case, Queue::Connects), 0);
            assert_eq!(
                unaccepted(&case),
                BACKLOG,
                "the waiting connect took the place"
            );
            assert!(close_scope(me, scope));
            let last = made.lock().expect("the connect completed");
            for client in &clients[1..] {
                let server = listener.accept(me).unwrap().unwrap();
                assert_eq!(number(&*server), number(&**client));
            }
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), last);
        });
    }
}

/// D-1838, D-2223, D-2049: a fiber that waits in `net::accept` or in
/// `net::connect` and that nothing in the case can wake has its line in
/// the report of the deadlocked case.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_wait_that_nothing_ends_is_a_deadlock() {
    for threads in THREADS {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let accepting = ended_case(&runtime, &domain, |me| {
            let listener = listening(me, &case_of(me), "localhost", 0);
            assert!(matches!(listener.accept(me), Err(Cancelled)));
            raise(me);
        });
        assert_eq!(
            accepting,
            (
                property::status::ENDED,
                "all fibers are blocked\n  blocked in net::accept at <unknown location>".to_owned()
            ),
            "at {threads} workers"
        );
        let connecting = ended_case(&runtime, &domain, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", listener.port()))
                .collect();
            let port = i64::from(listener.port());
            assert!(matches!(
                case.net_connect(me, "localhost", port),
                Err(Cancelled)
            ));
            assert_eq!(
                waiting(&case, Queue::Connects),
                0,
                "the cancelled connect left"
            );
            drop(clients);
            raise(me);
        });
        assert_eq!(
            connecting,
            (
                property::status::ENDED,
                "all fibers are blocked\n  blocked in net::connect at <unknown location>"
                    .to_owned()
            ),
            "at {threads} workers"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-1186, D-2225: a closed listener wakes the accepts that wait on it as
/// closed, refuses the connects that wait on it and later ones, resets the
/// connections it never accepted, whose close still succeeds, and still
/// answers its port; a second close and an accept are kind 12, and an
/// explicit listen takes its port again.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_closed_listener_wakes_refuses_and_resets() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let empty = listening(me, &case, "localhost", 0);
            let full = listening(me, &case, "localhost", 0);
            let port = full.port();
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", port))
                .collect();
            let ends: Ends = Arc::default();
            let scope = open_scope(me);
            let (accepting, seen) = (Arc::clone(&empty), Arc::clone(&ends));
            release(spawn_into(me, scope, move |fiber| {
                let got = accepting.accept(fiber).unwrap();
                seen.lock().push(("accept", kind(&got)));
                0
            }));
            yield_until(me, || waiting(&case, Queue::Accepts) == 1);
            let seen = Arc::clone(&ends);
            release(spawn_into(me, scope, move |fiber| {
                let got = case_of(fiber).net_connect(fiber, "localhost", i64::from(port));
                seen.lock().push(("connect", kind(&got.unwrap())));
                0
            }));
            yield_until(me, || waiting(&case, Queue::Connects) == 1);
            assert_eq!(full.close().map_err(|error| error.kind), Ok(()));
            assert_eq!(empty.close().map_err(|error| error.kind), Ok(()));
            assert!(close_scope(me, scope));
            let mut ends = ends.lock().clone();
            ends.sort_unstable();
            assert_eq!(
                ends,
                [
                    ("accept", Err(KIND_CLOSED)),
                    ("connect", Err(KIND_CONNECTION_REFUSED))
                ]
            );
            for client in &clients {
                assert_eq!(
                    kind(&client.read(me, 10).unwrap()),
                    Err(KIND_CONNECTION_RESET)
                );
                assert_eq!(
                    kind(&client.write(me, b"x").unwrap()),
                    Err(KIND_CONNECTION_RESET)
                );
                assert_eq!(client.close().map_err(|error| error.kind), Ok(()));
            }
            assert_eq!(full.port(), port, "local_port answers after a close");
            assert_eq!(full.close().map_err(|error| error.kind), Err(KIND_CLOSED));
            assert_eq!(kind(&empty.accept(me).unwrap()), Err(KIND_CLOSED));
            assert_eq!(
                kind(&case.net_connect(me, "localhost", i64::from(port)).unwrap()),
                Err(KIND_CONNECTION_REFUSED)
            );
            let again = listening(me, &case, "localhost", i64::from(port));
            assert_eq!(again.port(), port, "an explicit listen takes a closed port");
            drop(clients);
            assert_eq!(pairs(&case), 0);
        });
    }
}

/// D-1000, D-2223: an accept that a cancellation reaches while it waits
/// leaves its FIFO and takes nothing, so the next connect goes into the
/// backlog, unchanged by it.
// @decisions: D-1000
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_cancelled_accept_leaves_the_backlog_unchanged() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let cancelled: Arc<Mutex<Option<bool>>> = Arc::default();
            let (accepting, seen) = (Arc::clone(&listener), Arc::clone(&cancelled));
            release(spawn_into(me, inner, move |fiber| {
                let got = accepting.accept(fiber);
                let was = matches!(got, Err(Cancelled));
                *seen.lock() = Some(was);
                if was {
                    raise(fiber);
                }
                0
            }));
            yield_until(me, || waiting(&case, Queue::Accepts) == 1);
            cancel::cancel(&state);
            drop(state);
            // The body returns: its own cancellation is no failure (D-671).
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(waiting(&case, Queue::Accepts), 0);
            assert_eq!(unaccepted(&case), 0);
            let client = connected(me, &case, "localhost", listener.port());
            assert_eq!(unaccepted(&case), 1, "the cancelled accept took nothing");
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&*client));
        });
    }
}

/// D-1000, D-2223: a connect that comes after a cancellation won a waiting
/// accept, but before that accept runs again, skips it. The woken member is
/// held while the root acts (D-2041), so the connect finds it still in the
/// FIFO: the connection goes into the backlog, the waiter leaves the FIFO,
/// and the accept gives back `Cancelled` with nothing taken.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_connect_skips_an_accept_that_a_cancellation_won() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let accepting = Arc::clone(&listener);
            let cancelled = member(me, inner, move |fiber| accepting.accept(fiber));
            yield_until(me, || waiting(&case, Queue::Accepts) == 1);
            cancel::cancel(&state);
            drop(state);
            let client = connected(me, &case, "localhost", listener.port());
            assert_eq!(unaccepted(&case), 1, "the connect skipped the accept");
            assert_eq!(pairs(&case), 1);
            assert_eq!(waiting(&case, Queue::Accepts), 0, "the skip took it out");
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(waiting(&case, Queue::Accepts), 0);
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&*client));
        });
    }
}

/// D-1000, D-2219, D-2223: an accept's take that comes after a
/// cancellation won a waiting connect, but before that connect runs again,
/// completes no connect into the backlog: the backlog keeps 127, no
/// connection is made for the cancelled connect, and it leaves the FIFO.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_an_accept_skips_a_connect_that_a_cancellation_won() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let port = listener.port();
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", port))
                .collect();
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let cancelled = member(me, inner, move |fiber| {
                case_of(fiber).net_connect(fiber, "localhost", i64::from(port))
            });
            yield_until(me, || waiting(&case, Queue::Connects) == 1);
            cancel::cancel(&state);
            drop(state);
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&*clients[0]));
            assert_eq!(unaccepted(&case), BACKLOG - 1, "no connect took the place");
            assert_eq!(pairs(&case), BACKLOG, "no connection for the cancelled one");
            assert_eq!(waiting(&case, Queue::Connects), 0, "the skip took it out");
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(pairs(&case), BACKLOG);
        });
    }
}

/// D-1000, D-1186, D-2223: a listener's close that comes after a
/// cancellation won its waiting accept and its waiting connect, but before
/// they run again, settles and wakes neither: both give back `Cancelled`.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_close_wakes_no_waiter_that_a_cancellation_won() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let empty = listening(me, &case, "localhost", 0);
            let full = listening(me, &case, "localhost", 0);
            let port = full.port();
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", port))
                .collect();
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let accepting = Arc::clone(&empty);
            let accept = member(me, inner, move |fiber| accepting.accept(fiber));
            yield_until(me, || waiting(&case, Queue::Accepts) == 1);
            let connect = member(me, inner, move |fiber| {
                case_of(fiber).net_connect(fiber, "localhost", i64::from(port))
            });
            yield_until(me, || waiting(&case, Queue::Connects) == 1);
            cancel::cancel(&state);
            drop(state);
            for listener in [&empty, &full] {
                let woken = case.net.lock().close_listener(listener_number(&**listener));
                assert_eq!(
                    woken.map(|woken| woken.len()).map_err(|error| error.kind),
                    Ok(0),
                    "the close woke a cancelled waiter"
                );
            }
            assert_eq!(waiting(&case, Queue::Accepts), 0);
            assert_eq!(waiting(&case, Queue::Connects), 0);
            assert!(close_scope(me, inner));
            assert_eq!((*accept.lock(), *connect.lock()), (Some(true), Some(true)));
            assert_eq!(full.close().map_err(|error| error.kind), Err(KIND_CLOSED));
            drop(clients);
            assert_eq!(pairs(&case), 0);
        });
    }
}

/// D-1000, D-2223: an accept whose fiber a cancellation reached before it
/// waits gives back `Cancelled` and leaves no waiter in the FIFO, so the
/// next connect goes into the backlog.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_an_accept_cancelled_before_it_waits_leaves_no_waiter() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let (started, go) = (
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
            );
            let (accepting, began, may) =
                (Arc::clone(&listener), Arc::clone(&started), Arc::clone(&go));
            let cancelled = member(me, inner, move |fiber| {
                began.store(true, Ordering::SeqCst);
                yield_until(fiber, || may.load(Ordering::SeqCst));
                accepting.accept(fiber)
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            cancel::cancel(&state);
            drop(state);
            go.store(true, Ordering::SeqCst);
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(waiting(&case, Queue::Accepts), 0, "it left no waiter");
            let client = connected(me, &case, "localhost", listener.port());
            assert_eq!(unaccepted(&case), 1, "the connect went into the backlog");
            let server = listener.accept(me).unwrap().unwrap();
            assert_eq!(number(&*server), number(&*client));
        });
    }
}

/// D-1000, D-2223: an accept that a connect served keeps its connection
/// when a cancellation reaches it before it runs again: the connect won its
/// waiter first, so the accept returns the server end.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_served_accept_keeps_its_connection_when_cancelled() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let got: Arc<Mutex<Option<Result<u64, i64>>>> = Arc::default();
            let (accepting, seen) = (Arc::clone(&listener), Arc::clone(&got));
            release(spawn_into(me, inner, move |fiber| {
                let accepted = accepting.accept(fiber).expect("served, not cancelled");
                *seen.lock() = Some(
                    accepted
                        .map(|server| number(&*server))
                        .map_err(|error| error.kind),
                );
                0
            }));
            yield_until(me, || waiting(&case, Queue::Accepts) == 1);
            let client = connected(me, &case, "localhost", listener.port());
            cancel::cancel(&state);
            drop(state);
            assert!(close_scope(me, inner));
            assert_eq!(*got.lock(), Some(Ok(number(&*client))));
            assert_eq!(unaccepted(&case), 0);
            assert_eq!(waiting(&case, Queue::Accepts), 0);
        });
    }
}

/// D-2225: dropping a listener or a connection that is open acts as its
/// close: the listener's port refuses and is free, the connection it never
/// accepted is reset, and the peer of a dropped end reads the end of the
/// stream and is reset when it writes. A shut end gives the peer the end of
/// the stream too. The entries go with their last ends.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_dropped_handle_closes() {
    on_a_root(1, |me| {
        let case = case_of(me);
        let listener = listening(me, &case, "localhost", 0);
        let port = listener.port();
        let unaccepted_client = connected(me, &case, "localhost", port);
        drop(listener);
        assert_eq!(
            kind(&unaccepted_client.read(me, 10).unwrap()),
            Err(KIND_CONNECTION_RESET)
        );
        assert_eq!(
            kind(&case.net_connect(me, "localhost", i64::from(port)).unwrap()),
            Err(KIND_CONNECTION_REFUSED)
        );
        drop(unaccepted_client);
        assert_eq!(pairs(&case), 0);
        let listener = listening(me, &case, "localhost", i64::from(port));
        let client = connected(me, &case, "localhost", port);
        let server = listener.accept(me).unwrap().unwrap();
        drop(server);
        assert_eq!(kind(&client.read(me, 10).unwrap()), Ok(()));
        assert!(
            client.read(me, 10).unwrap().unwrap().is_none(),
            "the end of the stream"
        );
        assert_eq!(
            kind(&client.write(me, b"x").unwrap()),
            Err(KIND_CONNECTION_RESET)
        );
        assert_eq!(pairs(&case), 1);
        drop(client);
        assert_eq!(pairs(&case), 0);
        let client = connected(me, &case, "localhost", port);
        let server = listener.accept(me).unwrap().unwrap();
        assert_eq!(kind(&client.shutdown_write(me).unwrap()), Ok(()));
        assert!(
            server.read(me, 10).unwrap().unwrap().is_none(),
            "the end of the stream"
        );
        assert_eq!(client.close().map_err(|error| error.kind), Ok(()));
        assert_eq!(client.close().map_err(|error| error.kind), Err(KIND_CLOSED));
        assert_eq!(kind(&client.read(me, 10).unwrap()), Err(KIND_CLOSED));
        drop((client, server, listener));
        assert_eq!(pairs(&case), 0);
        assert!(case.net.lock().listeners.is_empty());
    });
}

/// D-1186, D-2225: dropping the last handle of a listener whose backlog is
/// full acts as its close: the connect that waits on it is woken and
/// refused, and no connection or listener entry is left once the clients
/// go.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_dropped_listener_refuses_a_waiting_connect() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let port = listener.port();
            let clients: Vec<_> = (0..BACKLOG)
                .map(|_| connected(me, &case, "localhost", port))
                .collect();
            let got: Arc<Mutex<Option<Result<(), i64>>>> = Arc::default();
            let seen = Arc::clone(&got);
            let inner = open_scope(me);
            release(spawn_into(me, inner, move |fiber| {
                let connect = case_of(fiber).net_connect(fiber, "localhost", i64::from(port));
                *seen.lock() = Some(kind(&connect.expect("refused, not cancelled")));
                0
            }));
            yield_until(me, || waiting(&case, Queue::Connects) == 1);
            assert_eq!(Arc::strong_count(&listener), 1, "the last handle");
            drop(listener);
            assert!(close_scope(me, inner));
            assert_eq!(*got.lock(), Some(Err(KIND_CONNECTION_REFUSED)));
            assert!(case.net.lock().listeners.is_empty());
            drop(clients);
            assert_eq!(pairs(&case), 0);
        });
    }
}

/// D-2051, D-2222: the finish takes the names of the network out, so a
/// connect after it is refused, while a listener that lives on still
/// answers its port, accepts the connection made before the finish, and
/// closes.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_the_finish_takes_the_names_out() {
    let runtime = testing::tuned(1, false, true);
    let domain = Domain::new();
    let outcome = root_outcome(&runtime, &domain, |me| {
        let (case, listener, client) = in_a_case(me, || {
            let case = case_of(me);
            let listener = listening(me, &case, "localhost", 0);
            let client = connected(me, &case, "localhost", listener.port());
            (case, listener, client)
        });
        assert_eq!(
            kind(
                &case
                    .net_connect(me, "localhost", i64::from(listener.port()))
                    .unwrap()
            ),
            Err(KIND_CONNECTION_REFUSED)
        );
        assert_eq!(listener.port(), 49_152);
        let server = listener.accept(me).unwrap().unwrap();
        assert_eq!(number(&*server), number(&*client));
        assert_eq!(unaccepted(&case), 0);
        assert_eq!(listener.close().map_err(|error| error.kind), Ok(()));
        drop((listener, client, server));
        assert_eq!(pairs(&case), 0);
        assert!(case.net.lock().listeners.is_empty());
        0
    });
    runtime.shutdown();
    assert_eq!(outcome, EntryOutcome::Returned(0));
}

/// A connected pair of `case`'s network: the client's end and the
/// server's; the listener is closed when it goes.
fn joined(me: &ExecCtx, case: &CaseRef) -> (Arc<dyn CaseConnection>, Arc<dyn CaseConnection>) {
    let listener = listening(me, case, "localhost", 0);
    let client: Arc<dyn CaseConnection> =
        Arc::from(connected(me, case, "localhost", listener.port()));
    let server: Arc<dyn CaseConnection> = Arc::from(
        listener
            .accept(me)
            .expect("the accept was not cancelled")
            .expect("the accept took the connection"),
    );
    (client, server)
}

/// What the direction of the connection `pair` that `side` reads holds:
/// its unread bytes, its waiting reads (for the read turn or for data), its
/// waiting writers, the write that waits for room, and whether its write
/// turn is held.
fn flow(case: &CaseRef, pair: u64, side: Side) -> (usize, usize, usize, usize, bool) {
    let mut net = case.net.lock();
    let flow = net
        .pairs
        .get_mut(&pair)
        .expect("the connection is there")
        .read_by(side);
    (
        flow.data.len(),
        flow.readers.len().saturating_add(flow.starved.len()),
        flow.writers.len(),
        flow.room.len(),
        flow.busy,
    )
}

/// The read turn of the direction of the connection `pair` that `side`
/// reads: the reads that wait for it, the read that holds it and waits for
/// data, and whether it is held.
fn read_turn(case: &CaseRef, pair: u64, side: Side) -> (usize, usize, bool) {
    let mut net = case.net.lock();
    let flow = net
        .pairs
        .get_mut(&pair)
        .expect("the connection is there")
        .read_by(side);
    (flow.readers.len(), flow.starved.len(), flow.reading)
}

/// The wait sites' operations of the members of `case` that wait, in
/// spawn order.
fn waits_of(case: &CaseRef) -> Vec<WaitOp> {
    let inner = case.inner.lock();
    inner
        .members
        .iter()
        .filter(|member| member.phase == Phase::Waiting)
        .filter_map(|member| {
            // SAFETY: a member in the list is not retired while the case's
            // lock is held, and only its wait site, an atomic, is read.
            let ctx = unsafe { member.fiber.ctx() };
            ctx.sched.wait_site().map(|(op, _)| op)
        })
        .collect()
}

/// `count` bytes that differ along the way, from `seed`.
fn pattern(count: usize, seed: usize) -> Vec<u8> {
    (0..count)
        .map(|at| {
            let byte = at.wrapping_mul(7).wrapping_add(seed) % 251;
            u8::try_from(byte).expect("below 251")
        })
        .collect()
}

/// What `end` reads until it has `count` bytes or reaches the end of its
/// stream.
fn read_up_to(me: &ExecCtx, end: &dyn CaseConnection, count: usize) -> Vec<u8> {
    let mut got = Vec::new();
    while got.len() < count {
        let limit = i64::try_from(count.saturating_sub(got.len())).expect("a small count");
        match end.read(me, limit).expect("not cancelled").expect("read") {
            Some(data) => got.extend(data),
            None => break,
        }
    }
    got
}

/// A read's data, or the kind of its failure.
type Read = Result<Option<Vec<u8>>, i64>;

/// [`Read`] of a read of `end` with `limit`, which must not be cancelled.
fn read_of(me: &ExecCtx, end: &dyn CaseConnection, limit: i64) -> Read {
    end.read(me, limit)
        .expect("not cancelled")
        .map_err(|error| error.kind)
}

/// D-999, D-1185, D-2225, D-2229: bytes go both ways; a read takes what is
/// there, at most its limit, and a limit below 1 counts as 1; after a
/// `shutdown_write` the peer reads the end, again and again, while the
/// other direction stays open; a second `shutdown_write` does nothing and
/// succeeds (D-2229), and a write after it is a reset; after the peer's
/// close a read is the end and a write a reset; an empty write fails only
/// on a closed end, as on the operating system's path, which makes no
/// system call for it; the entry goes with the last end.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_round_trip_carries_bytes_both_ways() {
    on_a_root(1, |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&client.write(me, b"howdy").unwrap()), Ok(()));
        assert_eq!(read_of(me, &*server, 3), Ok(Some(b"how".to_vec())));
        assert_eq!(read_of(me, &*server, 0), Ok(Some(b"d".to_vec())));
        assert_eq!(read_of(me, &*server, 10), Ok(Some(b"y".to_vec())));
        assert_eq!(kind(&server.write(me, b"world").unwrap()), Ok(()));
        assert_eq!(read_of(me, &*client, 64), Ok(Some(b"world".to_vec())));
        assert_eq!(kind(&client.shutdown_write(me).unwrap()), Ok(()));
        assert_eq!(
            kind(&client.shutdown_write(me).unwrap()),
            Ok(()),
            "a second shutdown_write (D-2229)"
        );
        assert_eq!(
            kind(&client.write(me, b"x").unwrap()),
            Err(KIND_CONNECTION_RESET),
            "a write after its own shutdown_write"
        );
        assert_eq!(
            kind(&client.write(me, b"").unwrap()),
            Ok(()),
            "an empty write sends nothing, so it does not fail"
        );
        assert_eq!(read_of(me, &*server, 10), Ok(None));
        assert_eq!(read_of(me, &*server, 10), Ok(None), "the end stays");
        assert_eq!(kind(&server.write(me, b"late").unwrap()), Ok(()));
        assert_eq!(read_of(me, &*client, 10), Ok(Some(b"late".to_vec())));
        assert_eq!(server.close().map_err(|error| error.kind), Ok(()));
        assert_eq!(read_of(me, &*client, 10), Ok(None), "the end after a close");
        assert_eq!(
            kind(&client.write(me, b"x").unwrap()),
            Err(KIND_CONNECTION_RESET),
            "a write after the peer closed"
        );
        assert_eq!(kind(&client.write(me, b"").unwrap()), Ok(()));
        assert_eq!(
            kind(&server.write(me, b"").unwrap()),
            Err(KIND_CLOSED),
            "an empty write on a closed end"
        );
        assert_eq!(pairs(&case), 1);
        drop((client, server));
        assert_eq!(pairs(&case), 0, "the entry goes with its last end");
    });
}

/// D-1843, D-2223, D-2225: a write of 128 KiB puts in 64 KiB and waits,
/// with the wait site `net::write_bytes`, until the peer reads; then it
/// puts in the rest and returns, and the peer reads every byte in order.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_write_waits_at_64_kib_until_the_peer_reads() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            let data = pattern(2 * BLOCK, 1);
            let done = Arc::new(AtomicBool::new(false));
            let scope = open_scope(me);
            let (writer, sent, finished) = (Arc::clone(&client), data.clone(), Arc::clone(&done));
            release(spawn_into(me, scope, move |fiber| {
                assert_eq!(kind(&writer.write(fiber, &sent).unwrap()), Ok(()));
                finished.store(true, Ordering::SeqCst);
                0
            }));
            yield_until(me, || flow(&case, id, Side::Server).3 == 1);
            assert_eq!(flow(&case, id, Side::Server), (BLOCK, 0, 0, 1, true));
            assert_eq!(waits_of(&case), [WaitOp::WriteBytes]);
            assert!(!done.load(Ordering::SeqCst), "the write waits");
            let first = read_of(me, &*server, i64::MAX).unwrap().unwrap();
            assert_eq!(first.len(), BLOCK, "a read takes at most 64 KiB");
            assert!(close_scope(me, scope));
            assert!(done.load(Ordering::SeqCst), "the write returned");
            let second = read_up_to(me, &*server, BLOCK);
            assert_eq!([first, second].concat(), data);
            assert_eq!(flow(&case, id, Side::Server), (0, 0, 0, 0, false));
        });
    }
}

/// D-1001, D-2223: two writes of one end take its turn one after the
/// other, in the order they came: the second waits behind the first, with
/// the wait site `net::write_bytes`, and the peer reads each whole.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_two_writers_stay_whole_in_fifo_order() {
    const EACH: usize = 100_000;
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            let scope = open_scope(me);
            for (letter, waiting) in [(b'a', 0), (b'b', 1)] {
                let writer = Arc::clone(&client);
                release(spawn_into(me, scope, move |fiber| {
                    let data = vec![letter; EACH];
                    assert_eq!(kind(&writer.write(fiber, &data).unwrap()), Ok(()));
                    0
                }));
                yield_until(me, || {
                    let (_, _, writers, room, _) = flow(&case, id, Side::Server);
                    room == 1 && writers == waiting
                });
            }
            assert_eq!(flow(&case, id, Side::Server), (BLOCK, 0, 1, 1, true));
            assert_eq!(waits_of(&case), [WaitOp::WriteBytes, WaitOp::WriteBytes]);
            let got = read_up_to(me, &*server, 2 * EACH);
            assert!(close_scope(me, scope));
            assert_eq!(got.len(), 2 * EACH);
            assert!(
                got[..EACH].iter().all(|&byte| byte == b'a'),
                "the first is whole"
            );
            assert!(
                got[EACH..].iter().all(|&byte| byte == b'b'),
                "the second is whole"
            );
        });
    }
}

/// D-1185, D-2223: a `shutdown_write` waits behind a write in progress,
/// with the wait site `net::shutdown_write`, and the peer reads the end
/// after every byte of that write.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_shutdown_write_waits_behind_a_blocked_write() {
    const SENT: usize = 100_000;
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            let scope = open_scope(me);
            let writer = Arc::clone(&client);
            release(spawn_into(me, scope, move |fiber| {
                assert_eq!(
                    kind(&writer.write(fiber, &pattern(SENT, 2)).unwrap()),
                    Ok(())
                );
                0
            }));
            yield_until(me, || flow(&case, id, Side::Server).3 == 1);
            let shutting = Arc::clone(&client);
            release(spawn_into(me, scope, move |fiber| {
                assert_eq!(kind(&shutting.shutdown_write(fiber).unwrap()), Ok(()));
                0
            }));
            yield_until(me, || flow(&case, id, Side::Server).2 == 1);
            assert_eq!(waits_of(&case), [WaitOp::WriteBytes, WaitOp::ShutdownWrite]);
            let got = read_up_to(me, &*server, 2 * SENT);
            assert_eq!(got, pattern(SENT, 2), "the end comes after the data");
            assert_eq!(read_of(me, &*server, 10), Ok(None));
            assert!(close_scope(me, scope));
        });
    }
}

/// D-2219: a close with unread data resets the peer, which first reads the
/// data that had arrived for it, then fails with the reset in every read,
/// write and `shutdown_write`; its close still succeeds.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_close_with_unread_data_resets_the_peer_after_its_data() {
    on_a_root(1, |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&server.write(me, b"howdy").unwrap()), Ok(()));
        assert_eq!(kind(&client.write(me, b"unread").unwrap()), Ok(()));
        assert_eq!(server.close().map_err(|error| error.kind), Ok(()));
        assert_eq!(read_of(me, &*client, 3), Ok(Some(b"how".to_vec())));
        assert_eq!(read_of(me, &*client, 10), Ok(Some(b"dy".to_vec())));
        assert_eq!(read_of(me, &*client, 10), Err(KIND_CONNECTION_RESET));
        assert_eq!(
            kind(&client.write(me, b"x").unwrap()),
            Err(KIND_CONNECTION_RESET)
        );
        assert_eq!(
            kind(&client.shutdown_write(me).unwrap()),
            Err(KIND_CONNECTION_RESET)
        );
        assert_eq!(client.close().map_err(|error| error.kind), Ok(()));
        assert_eq!(read_of(me, &*client, 10), Err(KIND_CLOSED));
        assert_eq!(read_of(me, &*server, 10), Err(KIND_CLOSED));
    });
}

/// D-1000, D-2223: a read that a cancellation reaches while it waits
/// leaves its FIFO and takes nothing; a write that one reaches while it
/// waits for room leaves the prefix it put in, and gives up the turn, so
/// the next write goes on.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_cancelled_reads_take_nothing_and_writes_leave_a_prefix() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            // A read.
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let reader = Arc::clone(&server);
            let cancelled = member(me, inner, move |fiber| reader.read(fiber, 10));
            yield_until(me, || flow(&case, id, Side::Server).1 == 1);
            cancel::cancel(&state);
            drop(state);
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(flow(&case, id, Side::Server), (0, 0, 0, 0, false));
            assert_eq!(
                read_turn(&case, id, Side::Server),
                (0, 0, false),
                "the cancelled read gave the read turn up"
            );
            assert_eq!(kind(&client.write(me, b"abc").unwrap()), Ok(()));
            assert_eq!(read_of(me, &*server, 10), Ok(Some(b"abc".to_vec())));
            // A write.
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let writer = Arc::clone(&client);
            let data = pattern(100_000, 4);
            let sent = data.clone();
            let cancelled = member(me, inner, move |fiber| writer.write(fiber, &sent));
            yield_until(me, || flow(&case, id, Side::Server).3 == 1);
            cancel::cancel(&state);
            drop(state);
            assert!(close_scope(me, inner));
            assert_eq!(*cancelled.lock(), Some(true));
            assert_eq!(flow(&case, id, Side::Server), (BLOCK, 0, 0, 0, false));
            let prefix = read_of(me, &*server, i64::MAX).unwrap().unwrap();
            assert_eq!(prefix, data[..BLOCK]);
            assert_eq!(kind(&client.write(me, b"z").unwrap()), Ok(()));
            assert_eq!(read_of(me, &*server, 10), Ok(Some(b"z".to_vec())));
        });
    }
}

/// D-1000, D-1185, D-2223: a write and a `shutdown_write` that a
/// cancellation reaches while they wait for the turn behind a blocked write
/// leave the connection as it was: they leave the FIFO of writers, the
/// blocked write keeps the turn and finishes, and the peer reads its bytes,
/// no other byte and no end.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_writes_cancelled_while_waiting_for_the_turn_change_nothing() {
    const SENT: usize = 100_000;
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            let outer = open_scope(me);
            let writer = Arc::clone(&client);
            release(spawn_into(me, outer, move |fiber| {
                let sent = pattern(SENT, 6);
                assert_eq!(kind(&writer.write(fiber, &sent).unwrap()), Ok(()));
                0
            }));
            yield_until(me, || flow(&case, id, Side::Server).3 == 1);
            let inner = open_scope(me);
            let state = me.conc.innermost_scope().expect("the scope is open");
            let second = Arc::clone(&client);
            let wrote = member(me, inner, move |fiber| second.write(fiber, b"stray"));
            yield_until(me, || flow(&case, id, Side::Server).2 == 1);
            let shutting = Arc::clone(&client);
            let shut = member(me, inner, move |fiber| shutting.shutdown_write(fiber));
            yield_until(me, || flow(&case, id, Side::Server).2 == 2);
            assert_eq!(
                waits_of(&case),
                [
                    WaitOp::WriteBytes,
                    WaitOp::WriteBytes,
                    WaitOp::ShutdownWrite
                ]
            );
            cancel::cancel(&state);
            drop(state);
            assert!(close_scope(me, inner));
            assert_eq!((*wrote.lock(), *shut.lock()), (Some(true), Some(true)));
            assert_eq!(
                flow(&case, id, Side::Server),
                (BLOCK, 0, 0, 1, true),
                "the blocked write keeps the turn"
            );
            let got = read_up_to(me, &*server, SENT);
            assert!(close_scope(me, outer));
            assert_eq!(got, pattern(SENT, 6));
            assert_eq!(flow(&case, id, Side::Server), (0, 0, 0, 0, false));
            assert_eq!(kind(&client.write(me, b"z").unwrap()), Ok(()));
            assert_eq!(
                read_of(me, &*server, 10),
                Ok(Some(b"z".to_vec())),
                "no stray byte and no end"
            );
        });
    }
}

/// D-1001, D-2223: reads of one direction take its read turn in the order
/// they came, and the read that holds it keeps it while it waits for data,
/// with the wait site `net::read_bytes` as the read queued behind it. So
/// two waiting reads of one byte each get the bytes of two writes in their
/// order, also when the case has dissolved and its fibers run in parallel,
/// as the operating system's path serves them.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_reads_of_one_direction_are_served_in_the_order_they_came() {
    for threads in THREADS {
        for dissolved in [false, true] {
            on_a_root(threads, move |me| {
                let case = case_of(me);
                let (client, server) = joined(me, &case);
                let id = number(&*client);
                if dissolved {
                    case.dissolve_now(me);
                }
                let got: Arc<Mutex<Vec<(usize, Read)>>> = Arc::default();
                let scope = open_scope(me);
                for order in [0, 1] {
                    let (reader, seen) = (Arc::clone(&server), Arc::clone(&got));
                    release(spawn_into(me, scope, move |fiber| {
                        let read = read_of(fiber, &*reader, 1);
                        seen.lock().push((order, read));
                        0
                    }));
                    yield_until(me, || {
                        read_turn(&case, id, Side::Server) == (order, 1, true)
                    });
                }
                if !dissolved {
                    assert_eq!(waits_of(&case), [WaitOp::ReadBytes, WaitOp::ReadBytes]);
                }
                assert_eq!(kind(&client.write(me, b"A").unwrap()), Ok(()));
                assert_eq!(kind(&client.write(me, b"B").unwrap()), Ok(()));
                assert!(close_scope(me, scope));
                let mut got = got.lock().clone();
                got.sort_unstable();
                assert_eq!(
                    got,
                    [(0, Ok(Some(b"A".to_vec()))), (1, Ok(Some(b"B".to_vec())))],
                    "at {threads} workers, dissolved: {dissolved}"
                );
                assert_eq!(read_turn(&case, id, Side::Server), (0, 0, false));
            });
        }
    }
}

/// D-1063, D-2225: a `close` of an end wakes the waiters of that same end
/// with kind 12: the write that waits for room, the read that holds the
/// read turn and waits for data, and the read queued behind it; no turn
/// stays held.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_close_wakes_the_waiters_of_its_own_end_as_closed() {
    const SENT: usize = 100_000;
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            let ends: Ends = Arc::default();
            let scope = open_scope(me);
            let (writer, seen) = (Arc::clone(&client), Arc::clone(&ends));
            release(spawn_into(me, scope, move |fiber| {
                let wrote = writer.write(fiber, &pattern(SENT, 7)).unwrap();
                seen.lock().push(("write", kind(&wrote)));
                0
            }));
            yield_until(me, || flow(&case, id, Side::Server).3 == 1);
            for queued in [0, 1] {
                let (reader, seen) = (Arc::clone(&client), Arc::clone(&ends));
                release(spawn_into(me, scope, move |fiber| {
                    let read = reader.read(fiber, 10).unwrap();
                    seen.lock().push(("read", kind(&read)));
                    0
                }));
                yield_until(me, || {
                    read_turn(&case, id, Side::Client) == (queued, 1, true)
                });
            }
            assert_eq!(
                waits_of(&case),
                [WaitOp::WriteBytes, WaitOp::ReadBytes, WaitOp::ReadBytes]
            );
            assert_eq!(client.close().map_err(|error| error.kind), Ok(()));
            assert!(close_scope(me, scope));
            let mut ends = ends.lock().clone();
            ends.sort_unstable();
            assert_eq!(
                ends,
                [
                    ("read", Err(KIND_CLOSED)),
                    ("read", Err(KIND_CLOSED)),
                    ("write", Err(KIND_CLOSED)),
                ]
            );
            assert_eq!(flow(&case, id, Side::Server), (BLOCK, 0, 0, 0, false));
            assert_eq!(flow(&case, id, Side::Client), (0, 0, 0, 0, false));
            assert_eq!(read_turn(&case, id, Side::Client), (0, 0, false));
            drop(server);
        });
    }
}

/// D-2219, D-2225: when the last reference to an end with unread data
/// goes, the finalizer's close resets the peer and wakes its waiting
/// reader with the reset; the entry stays while the peer's end is held.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_dropped_end_with_unread_data_resets_the_peer_and_wakes_its_reader() {
    for threads in THREADS {
        on_a_root(threads, |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            assert_eq!(kind(&client.write(me, b"never read").unwrap()), Ok(()));
            let got: Arc<Mutex<Option<Read>>> = Arc::default();
            let scope = open_scope(me);
            let (reader, seen) = (Arc::clone(&client), Arc::clone(&got));
            release(spawn_into(me, scope, move |fiber| {
                *seen.lock() = Some(read_of(fiber, &*reader, 10));
                0
            }));
            yield_until(me, || flow(&case, id, Side::Client).1 == 1);
            assert_eq!(waits_of(&case), [WaitOp::ReadBytes]);
            assert_eq!(Arc::strong_count(&server), 1);
            drop(server);
            assert!(close_scope(me, scope));
            assert_eq!(*got.lock(), Some(Err(KIND_CONNECTION_RESET)));
            assert_eq!(pairs(&case), 1, "the client's end is held");
            drop(client);
            assert_eq!(pairs(&case), 0);
        });
    }
}

/// D-2051, D-2222: the ends of a dissolved case are in-memory pipes. Four
/// fibers run in parallel on one connection at 8 workers, a writer and a
/// reader in each direction, with no turn of the case between them; the
/// network's lock alone serializes them, and each reader gets every byte in
/// order, then the end.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_dissolved_case_s_ends_are_pipes_for_fibers_in_parallel() {
    const TOTAL: usize = 300_000;
    const CHUNK: usize = 7_000;
    on_a_root(8, |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        case.dissolve_now(me);
        assert_eq!(case.seen().mode, CaseMode::Dissolved);
        let finished: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let scope = open_scope(me);
        for (writing, reading, seed) in [
            (Arc::clone(&client), Arc::clone(&server), 3),
            (Arc::clone(&server), Arc::clone(&client), 5),
        ] {
            let done = Arc::clone(&finished);
            release(spawn_into(me, scope, move |fiber| {
                for chunk in pattern(TOTAL, seed).chunks(CHUNK) {
                    assert_eq!(kind(&writing.write(fiber, chunk).unwrap()), Ok(()));
                }
                assert_eq!(kind(&writing.shutdown_write(fiber).unwrap()), Ok(()));
                done.lock().push("wrote");
                0
            }));
            let done = Arc::clone(&finished);
            release(spawn_into(me, scope, move |fiber| {
                let got = read_up_to(fiber, &*reading, 2 * TOTAL);
                assert_eq!(got, pattern(TOTAL, seed));
                assert_eq!(read_of(fiber, &*reading, 10), Ok(None));
                done.lock().push("read");
                0
            }));
        }
        assert!(close_scope(me, scope));
        let mut finished = finished.lock().clone();
        finished.sort_unstable();
        assert_eq!(finished, ["read", "read", "wrote", "wrote"]);
    });
}

/// D-2217, D-2232: a write splits its data into even pieces, in order:
/// each has the length divided by the count, and the first `length %
/// count` one byte more; one piece is the whole, and a count past the
/// length is clamped.
#[test]
fn case_net_pure_a_write_splits_into_even_pieces_in_order() {
    let split = |data: &[u8], count| -> Vec<Vec<u8>> {
        even_pieces(data, count).map(<[u8]>::to_vec).collect()
    };
    assert_eq!(split(b"abcdefghij", 1), [b"abcdefghij".to_vec()]);
    assert_eq!(
        split(b"abcdefghij", 3),
        [b"abcd".to_vec(), b"efg".to_vec(), b"hij".to_vec()]
    );
    assert_eq!(
        split(b"abcdefghij", 4),
        [
            b"abc".to_vec(),
            b"def".to_vec(),
            b"gh".to_vec(),
            b"ij".to_vec()
        ]
    );
    let eight = split(b"abcdefgh", MOST_PIECES);
    assert_eq!(eight.len(), MOST_PIECES);
    assert!(eight.iter().all(|piece| piece.len() == 1));
    assert_eq!(split(b"ab", 5), [b"a".to_vec(), b"b".to_vec()]);
    let long = pattern(100_001, 3);
    let pieces = split(&long, 7);
    assert_eq!(
        pieces.iter().map(Vec::len).collect::<Vec<_>>(),
        [14_286, 14_286, 14_286, 14_286, 14_286, 14_286, 14_285]
    );
    assert_eq!(pieces.concat(), long);
}

/// The place of a decision point that no frame of Cheby code published, as
/// the tests here, which call the network's objects from Rust, have it.
const UNKNOWN: &str = "<unknown location>";

/// D-1843, D-2216, D-2217, D-2224: replaying a world, strictly or
/// leniently, gives the exact splits: a write of 10 bytes in three pieces,
/// `abcd`, `efg`, `hij`, takes a counted decision before each piece
/// after the first, and three reads take 7 of 10 bytes, 1 of 2 and the
/// last 2. Piece counts and read sizes are recorded and not counted, a
/// choice of 0 writes no line, and a case that does not render writes
/// none.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_replay_gives_the_exact_byte_splits() {
    for (mode, render) in [
        (Mode::Strict, true),
        (Mode::Lenient, true),
        (Mode::Strict, false),
    ] {
        let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
        let seen = Arc::clone(&reads);
        let walked = on_a_root_in(1, mode, vec![2, 3, 1, 0], render, move |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            assert_eq!(kind(&client.write(me, b"abcdefghij").unwrap()), Ok(()));
            let (_, written) = case.walked();
            for limit in [64, 2, 64] {
                seen.lock().push(read_of(me, &*server, limit));
            }
            i64::try_from(written).expect("a small count")
        });
        assert_eq!(
            *reads.lock(),
            [
                Ok(Some(b"abcdefg".to_vec())),
                Ok(Some(b"h".to_vec())),
                Ok(Some(b"ij".to_vec())),
            ],
            "{mode:?}"
        );
        assert_eq!(walked.world, [2, 3, 1, 0], "{mode:?}");
        assert_eq!(walked.status, 0, "{mode:?}");
        assert_eq!(
            (walked.value, walked.decisions),
            (2, 2),
            "two decisions before the pieces, and none for the choices"
        );
        let lines = if render {
            format!(
                "  pieces at {UNKNOWN} in net::write_bytes: 10 bytes in 3 pieces\n  \
                 short read at {UNKNOWN} in net::read_bytes: 7 of 10 bytes\n  \
                 short read at {UNKNOWN} in net::read_bytes: 1 of 2 bytes\n"
            )
        } else {
            String::new()
        };
        assert_eq!(walked.lines, lines, "{mode:?}");
    }
}

/// D-1963, D-2047, D-2224: a replayed choice above its bound is read as the
/// bound, eight pieces and a read of one byte; a strict replay marks that
/// as an overrun and a lenient one does not. A strict replay that leaves a
/// choice that is not 0 unread is marked so, and a lenient one is not.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_choices_above_their_bounds_and_left_unread_are_marked() {
    for (mode, world, status) in [
        (Mode::Lenient, vec![99, 99], 0),
        (Mode::Strict, vec![99, 99], property::status::OVERRUN),
        (Mode::Strict, vec![7, 9, 0, 4], property::status::UNREAD),
        (Mode::Lenient, vec![7, 9, 0, 4], 0),
    ] {
        let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
        let seen = Arc::clone(&reads);
        let walked = on_a_root_in(1, mode, world.clone(), true, move |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            assert_eq!(kind(&client.write(me, b"abcdefghij").unwrap()), Ok(()));
            seen.lock().push(read_of(me, &*server, 64));
            0
        });
        assert_eq!(
            *reads.lock(),
            [Ok(Some(b"a".to_vec()))],
            "{mode:?} {world:?}"
        );
        assert_eq!(walked.world, [7, 9], "{mode:?} {world:?}");
        assert_eq!(walked.status, status, "{mode:?} {world:?}");
        assert_eq!(walked.decisions, 7, "a decision before each of 7 pieces");
        assert_eq!(
            walked.lines,
            format!(
                "  pieces at {UNKNOWN} in net::write_bytes: 10 bytes in 8 pieces\n  \
                 short read at {UNKNOWN} in net::read_bytes: 1 of 10 bytes\n"
            )
        );
    }
}

/// D-2217, D-2224: an empty write draws nothing and takes no decision, and
/// neither does a write of one byte, a read that finds one byte, or one
/// that may take one: each has one candidate. So a strict replay of one
/// choice leaves it unread, and a lenient one drops it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_an_empty_write_and_single_bytes_draw_nothing() {
    for (mode, status) in [(Mode::Strict, property::status::UNREAD), (Mode::Lenient, 0)] {
        let walked = on_a_root_in(1, mode, vec![5], true, move |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            assert_eq!(kind(&client.write(me, b"").unwrap()), Ok(()));
            assert_eq!(kind(&client.write(me, b"x").unwrap()), Ok(()));
            assert_eq!(read_of(me, &*server, 64), Ok(Some(b"x".to_vec())));
            assert_eq!(kind(&client.write(me, b"y").unwrap()), Ok(()));
            assert_eq!(kind(&client.write(me, b"z").unwrap()), Ok(()));
            assert_eq!(read_of(me, &*server, 1), Ok(Some(b"y".to_vec())));
            assert_eq!(read_of(me, &*server, 1), Ok(Some(b"z".to_vec())));
            0
        });
        let nothing = (Vec::<i64>::new(), 0, String::new());
        assert_eq!(
            (walked.world, walked.decisions, walked.lines),
            nothing,
            "{mode:?}"
        );
        assert_eq!(walked.status, status, "{mode:?}");
    }
}

/// D-2041, D-2217, D-2223: the pieces of a write arrive one by one. A read
/// waits for data; the write, in another fiber, draws three pieces, and its
/// first piece serves the read. At the decision before the second piece the
/// world lets the reader act, and it takes the four bytes of the first
/// piece; it waits again, and the write delivers the other two pieces, the
/// second decision keeping the writer, before the reader takes the six
/// bytes left. The report shows the pieces and the switch at the write.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_the_pieces_of_a_write_arrive_one_by_one() {
    for threads in THREADS {
        let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
        let seen = Arc::clone(&reads);
        let walked = on_a_root_in(
            threads,
            Mode::Strict,
            vec![2, 1, 0, 0, 0],
            true,
            move |me| {
                let case = case_of(me);
                let (client, server) = joined(me, &case);
                let scope = open_scope(me);
                let writer = Arc::clone(&client);
                release(spawn_into(me, scope, move |fiber| {
                    assert_eq!(kind(&writer.write(fiber, b"abcdefghij").unwrap()), Ok(()));
                    0
                }));
                for _ in 0..2 {
                    seen.lock().push(read_of(me, &*server, 64));
                }
                assert!(close_scope(me, scope));
                0
            },
        );
        assert_eq!(
            *reads.lock(),
            [Ok(Some(b"abcd".to_vec())), Ok(Some(b"efghij".to_vec()))],
            "at {threads} workers"
        );
        assert_eq!(walked.world, [2, 1, 0, 0, 0], "at {threads} workers");
        assert_eq!(walked.status, 0, "at {threads} workers");
        assert_eq!(
            walked.lines,
            format!(
                "  pieces at {UNKNOWN} in net::write_bytes: 10 bytes in 3 pieces\n  \
                 switch at {UNKNOWN} in net::write_bytes: fiber 1 acts\n"
            ),
            "at {threads} workers"
        );
    }
}

/// D-2218, D-2224: a dissolved case draws nothing: its reads take all they
/// may and its writes are one piece, whatever the world holds.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_dissolved_case_draws_no_pieces_and_no_sizes() {
    let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
    let seen = Arc::clone(&reads);
    let walked = on_a_root_in(1, Mode::Lenient, vec![3, 5], true, move |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        case.dissolve_now(me);
        assert_eq!(kind(&client.write(me, b"abcdefghij").unwrap()), Ok(()));
        seen.lock().push(read_of(me, &*server, 64));
        0
    });
    assert_eq!(*reads.lock(), [Ok(Some(b"abcdefghij".to_vec()))]);
    assert_eq!(
        (walked.world, walked.decisions, walked.lines),
        (Vec::new(), 0, String::new())
    );
}

/// The `Ok` value of an owned `Result` that a kernel gave, owned, with the
/// `Result` dropped; a test failure for an `Err`.
fn ok_of(word: Word) -> Word {
    // SAFETY: a live `Result` owned by the test.
    unsafe {
        let parts = values::read_result(word);
        let value = parts.expect("the kernel succeeded");
        rc::dup(value);
        rc::drop(word);
        value
    }
}

/// D-2041, D-2217, D-2218, D-2224: through the kernels of `std::net`, a
/// write counts the decision at its entry and one before each piece after
/// the first, four for four pieces, and a read counts the one at its entry;
/// the piece count and the read's size are recorded and count none.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_the_kernels_count_the_entry_and_each_later_piece() {
    let counts: Arc<Mutex<Vec<u64>>> = Arc::default();
    let seen = Arc::clone(&counts);
    let walked = on_a_root_in(1, Mode::Strict, vec![3, 2], false, move |me| {
        let ctx = ctx_of(me);
        let case = case_of(me);
        let host = values::string("localhost");
        let data = values::bytes(b"abcdefgh");
        // SAFETY: the running fiber's context and live values, borrowed, as
        // for every kernel call below.
        let listener = ok_of(unsafe { cheby_net_sys_listen(ctx, host, 0) });
        // SAFETY: as above.
        let port = unsafe { cheby_net_sys_local_port(ctx, listener) };
        // SAFETY: as above.
        let client = ok_of(unsafe { cheby_net_sys_connect(ctx, host, port) });
        // SAFETY: as above.
        let server = ok_of(unsafe { cheby_net_sys_accept(ctx, listener) });
        let (_, before) = case.walked();
        // SAFETY: as above.
        let written = ok_of(unsafe { cheby_net_sys_write_bytes(ctx, client, data) });
        let (_, between) = case.walked();
        // SAFETY: as above.
        let read = ok_of(unsafe { cheby_net_sys_read_bytes(ctx, server, 64) });
        let (_, after) = case.walked();
        // SAFETY: a live `Option<Bytes>` owned by the test.
        let got =
            unsafe { values::read_option(read).map(|bytes| values::bytes_of(bytes).to_vec()) };
        assert_eq!(got, Some(b"abcdef".to_vec()), "6 of 8 bytes");
        seen.lock().extend([
            between.saturating_sub(before),
            after.saturating_sub(between),
        ]);
        for word in [host, data, listener, client, server, written, read] {
            // SAFETY: owned by the test.
            unsafe { rc::drop(word) };
        }
        0
    });
    assert_eq!(*counts.lock(), [4, 1], "the write's, then the read's");
    assert_eq!(walked.world, [3, 2]);
    assert_eq!(walked.status, 0);
}

/// How a write of [`wrote`] ended: not yet, cancelled, or the kind of its
/// failure or `Ok(())`.
type Ended = Option<Option<Result<(), i64>>>;

/// Where [`wrote`] records how its write ended.
type Wrote = Arc<Mutex<Ended>>;

/// What [`flow`] gives of a direction.
type FlowState = (usize, usize, usize, usize, bool);

/// The two ends of a connection, as [`joined`] gives them.
type Joined = (Arc<dyn CaseConnection>, Arc<dyn CaseConnection>);

/// Spawns into `scope` a member that writes `data` on `end` and records
/// how the write ended, then raises a cancellation that the write gave
/// back, as a kernel does.
fn wrote(me: &ExecCtx, scope: Word, end: &Arc<dyn CaseConnection>, data: &'static [u8]) -> Wrote {
    let ended: Wrote = Arc::default();
    let seen = Arc::clone(&ended);
    let end = Arc::clone(end);
    release(spawn_into(me, scope, move |fiber| {
        let result = end.write(fiber, data);
        let cancelled = result.is_err();
        *seen.lock() = Some(result.ok().map(|written| kind(&written)));
        if cancelled {
            raise(fiber);
        }
        0
    }));
    ended
}

/// Which writer of [`case_net_a_cancellation_between_pieces_or_in_the_fifo`]
/// the cancellation reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Struck {
    /// The write that holds the turn, at its decision between two pieces.
    Writing,
    /// The write that waits for the turn behind it.
    Queued,
}

/// D-1000, D-2041, D-2217, D-2223, D-2224: a write of 9 bytes in fiber 2
/// draws two pieces, `abcde` and `fghi`; its first piece serves the read of
/// the body's fiber, and at the decision before the second the world lets
/// fiber 3 act, whose write of `xyz` waits for the turn in the FIFO of
/// writers; then the body's fiber, which reads `abcde` and cancels a scope.
/// When that is the scope of the write that holds the turn, the write
/// finds the cancellation after its decision and ends cancelled with the
/// first piece sent, and the queued write gets the turn and delivers its
/// data whole. When it is the scope of the queued write, that write leaves
/// the FIFO having drawn nothing, and the first write delivers its second
/// piece. Strict replays of exact worlds, at 1 and 4 workers: a draw that
/// the code made or skipped against this would change the record, which
/// holds the queued write's piece count only when it got the turn; the
/// decisions counted are pinned too, the one before the second piece among
/// them.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_cancellation_between_pieces_or_in_the_fifo() {
    for threads in THREADS {
        for struck in [Struck::Writing, Struck::Queued] {
            let at = format!("{struck:?} at {threads} workers");
            let world = match struck {
                Struck::Writing => vec![0, 0, 1, 2, 0, 0, 0, 0, 0, 0],
                Struck::Queued => vec![0, 0, 1, 2, 0, 0, 0, 0, 0],
            };
            let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
            let ends: Arc<Mutex<Vec<Ended>>> = Arc::default();
            let turn: Arc<Mutex<Option<FlowState>>> = Arc::default();
            let (seen, ended, held) = (Arc::clone(&reads), Arc::clone(&ends), Arc::clone(&turn));
            let walked = on_a_root_in(threads, Mode::Strict, world.clone(), true, move |me| {
                let case = case_of(me);
                let (client, server) = joined(me, &case);
                let id = number(&*client);
                let outer = open_scope(me);
                let inner = open_scope(me);
                let state = me.conc.innermost_scope().expect("the scope is open");
                let (first_scope, queued_scope) = match struck {
                    Struck::Writing => (inner, outer),
                    Struck::Queued => (outer, inner),
                };
                let first = wrote(me, first_scope, &client, b"abcdefghi");
                let queued = wrote(me, queued_scope, &client, b"xyz");
                seen.lock().push(read_of(me, &*server, 64));
                *held.lock() = Some(flow(&case, id, Side::Server));
                cancel::cancel(&state);
                drop(state);
                assert!(close_scope(me, inner));
                seen.lock().push(read_of(me, &*server, 64));
                assert!(close_scope(me, outer));
                assert_eq!(flow(&case, id, Side::Server), (0, 0, 0, 0, false));
                ended.lock().extend([*first.lock(), *queued.lock()]);
                0
            });
            let (second, ending, decisions) = match struck {
                Struck::Writing => (b"xyz".to_vec(), [Some(None), Some(Some(Ok(())))], 10),
                Struck::Queued => (b"fghi".to_vec(), [Some(Some(Ok(()))), Some(None)], 9),
            };
            assert_eq!(
                *turn.lock(),
                Some((0, 0, 1, 0, true)),
                "{at}: the first write holds the turn, the second waits for it"
            );
            assert_eq!(
                *reads.lock(),
                [Ok(Some(b"abcde".to_vec())), Ok(Some(second))],
                "{at}"
            );
            assert_eq!(*ends.lock(), ending, "{at}");
            assert_eq!(walked.world, world, "{at}");
            assert_eq!(walked.status, 0, "{at}");
            assert_eq!(walked.decisions, decisions, "{at}");
            assert_eq!(
                walked.lines,
                format!(
                    "  pieces at {UNKNOWN} in net::write_bytes: 9 bytes in 2 pieces\n  \
                     switch at {UNKNOWN} in net::write_bytes: fiber 3 acts (spawned at {UNKNOWN})\n"
                ),
                "{at}"
            );
        }
    }
}

/// D-2050, D-2058, D-2224: once the case's scope is cancelled the case
/// drains, and a write and a read draw nothing: the write is one piece and
/// the read takes all it may. A strict replay of one choice that is not 0
/// leaves it unread.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_draining_case_draws_no_pieces_and_no_sizes() {
    let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
    let seen = Arc::clone(&reads);
    let walked = on_a_root_in(1, Mode::Strict, vec![5], true, move |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let scope = open_scope(me);
        property::enter_case(me);
        let state = me.conc.innermost_scope().expect("the scope is open");
        cancel::cancel(&state);
        drop(state);
        assert_eq!(kind(&client.write(me, b"abcdefghij").unwrap()), Ok(()));
        assert_eq!(case.seen().mode, CaseMode::Draining);
        seen.lock().push(read_of(me, &*server, 64));
        let closed = close_scope(me, scope);
        i64::from(closed)
    });
    assert_eq!(*reads.lock(), [Ok(Some(b"abcdefghij".to_vec()))]);
    assert_eq!(
        (walked.world, walked.lines, walked.status, walked.value),
        (Vec::new(), String::new(), property::status::UNREAD, 1)
    );
}

/// D-2217, D-2224, D-2225: a write that fails at once, on its own closed
/// end or after its peer closed, draws no piece count. A strict replay of
/// one choice that is not 0 leaves it unread.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_write_that_fails_at_once_draws_no_pieces() {
    let walked = on_a_root_in(1, Mode::Strict, vec![5], true, move |me| {
        let case = case_of(me);
        let (client, _server) = joined(me, &case);
        assert_eq!(kind(&client.close()), Ok(()));
        let closed = client.write(me, b"abcdefghij").unwrap();
        assert_eq!(kind(&closed), Err(KIND_CLOSED));
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&server.close()), Ok(()));
        let reset = client.write(me, b"abcdefghij").unwrap();
        assert_eq!(kind(&reset), Err(KIND_CONNECTION_RESET));
        0
    });
    assert_eq!(
        (walked.world, walked.lines, walked.decisions, walked.status),
        (Vec::new(), String::new(), 0, property::status::UNREAD)
    );
}

/// D-2055, D-2224: a fiber outside the case that writes and reads on the
/// case's connections draws nothing, since only the case's acting member
/// records a choice: its write is one piece and its read takes all it may.
/// The case's body waits for it with yields, with one member, which
/// record nothing, so a strict replay of one choice that is not 0 leaves it
/// unread.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_fiber_outside_the_case_draws_nothing() {
    for threads in THREADS {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let ends: Arc<Mutex<Option<Joined>>> = Arc::default();
        let done = Arc::new(AtomicBool::new(false));
        let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
        let outside = {
            let (ends, done, seen) = (Arc::clone(&ends), Arc::clone(&done), Arc::clone(&reads));
            testing::start_root_with(&runtime, &detached_tests::config(&domain), move |me| {
                let (client, server) = loop {
                    let taken = ends.lock().take();
                    if let Some(joined) = taken {
                        break joined;
                    }
                    testing::yield_turn(me);
                };
                assert!(property::case_ref(me).is_none(), "outside the case");
                assert_eq!(kind(&client.write(me, b"abcdefghij").unwrap()), Ok(()));
                seen.lock().push(read_of(me, &*server, 64));
                drop((client, server));
                done.store(true, Ordering::SeqCst);
                0
            })
        };
        let (shared, finished) = (Arc::clone(&ends), Arc::clone(&done));
        let walked = walked_on(
            &runtime,
            &domain,
            Mode::Strict,
            vec![5],
            true,
            false,
            move |me| {
                let case = case_of(me);
                *shared.lock() = Some(joined(me, &case));
                yield_until(me, || finished.load(Ordering::SeqCst));
                0
            },
        );
        let outcome = outside
            .recv_timeout(testing::hang())
            .expect("the outside root hung");
        runtime.shutdown();
        assert_eq!(outcome, EntryOutcome::Returned(0), "at {threads} workers");
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
        assert_eq!(*reads.lock(), [Ok(Some(b"abcdefghij".to_vec()))]);
        assert_eq!(
            (walked.world, walked.lines, walked.status),
            (Vec::new(), String::new(), property::status::UNREAD),
            "at {threads} workers"
        );
    }
}

/// D-2216, D-2220: under `with_network_faults` a connect that finds a
/// listener draws a refusal; a strict replay of choice 1 refuses it, with
/// its `refused` line, and of choice 0 lets the next one complete. A
/// connect that finds no listener is refused with no choice.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_replay_a_refusal() {
    let walked = with_faults(Mode::Strict, vec![1, 0], |me| {
        let case = case_of(me);
        let listener = listening(me, &case, "localhost", 0);
        let port = i64::from(listener.port());
        let refused = case
            .net_connect(me, "localhost", port)
            .expect("not cancelled");
        assert_eq!(kind(&refused), Err(KIND_CONNECTION_REFUSED));
        let made = case
            .net_connect(me, "localhost", port)
            .expect("not cancelled");
        assert_eq!(kind(&made), Ok(()));
        let nobody = case.net_connect(me, "localhost", 1).expect("not cancelled");
        assert_eq!(kind(&nobody), Err(KIND_CONNECTION_REFUSED));
        0
    });
    assert_eq!(walked.world, [1, 0]);
    assert_eq!(walked.status, 0);
    assert_eq!(walked.decisions, 0, "a fault counts no decision");
    assert_eq!(
        walked.lines,
        format!("  refused at {UNKNOWN} in net::connect\n")
    );
}

/// D-2220, D-2230: a reset drawn at the entry of a read is harsh. The read
/// fails with the reset, the unread bytes are dropped, every later read and
/// non-empty write on either end fails with it and draws nothing, an empty
/// write on either end succeeds until that end is closed, and both closes
/// succeed.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_reset_drawn_at_a_read_is_harsh() {
    // The connect, the write's reset, its pieces, its delay, the read's
    // reset.
    let walked = with_faults(Mode::Strict, vec![0, 0, 0, 0, 1], |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let pair = number(&*client);
        assert_eq!(kind(&client.write(me, b"hello").unwrap()), Ok(()));
        assert_eq!(flow(&case, pair, Side::Server).0, 5);
        assert_eq!(read_of(me, &*server, 64), Err(KIND_CONNECTION_RESET));
        assert_eq!(
            flow(&case, pair, Side::Server).0,
            0,
            "the bytes are dropped"
        );
        assert_eq!(read_of(me, &*server, 64), Err(KIND_CONNECTION_RESET));
        assert_eq!(read_of(me, &*client, 64), Err(KIND_CONNECTION_RESET));
        let reset = Err(KIND_CONNECTION_RESET);
        assert_eq!(kind(&server.write(me, b"x").unwrap()), reset);
        assert_eq!(kind(&client.write(me, b"y").unwrap()), reset);
        // D-2230: an empty write sends nothing, so it fails only on a
        // closed end, as on the operating system's path, which makes no
        // system call for it, also after a fault's reset.
        assert_eq!(kind(&client.write(me, b"").unwrap()), Ok(()));
        assert_eq!(kind(&server.write(me, b"").unwrap()), Ok(()));
        assert_eq!(kind(&server.close()), Ok(()));
        assert_eq!(kind(&client.close()), Ok(()));
        // A closed end fails an empty write as it fails every operation.
        let closed = Err(KIND_CLOSED);
        assert_eq!(kind(&server.write(me, b"").unwrap()), closed);
        assert_eq!(kind(&client.write(me, b"").unwrap()), closed);
        0
    });
    assert_eq!(walked.world, [0, 0, 0, 0, 1]);
    assert_eq!(walked.status, 0, "every later operation drew nothing");
    assert_eq!(
        walked.lines,
        format!("  reset at {UNKNOWN} in net::read_bytes\n")
    );
}

/// D-2220: a reset drawn at the entry of a write fails the write, which
/// sends nothing, and the peer's read fails with it too. An empty write
/// draws no reset.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_reset_drawn_at_a_write_sends_nothing() {
    let walked = with_faults(Mode::Strict, vec![0, 1], |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&client.write(me, b"").unwrap()), Ok(()));
        assert_eq!(
            kind(&client.write(me, b"hello").unwrap()),
            Err(KIND_CONNECTION_RESET)
        );
        assert_eq!(read_of(me, &*server, 64), Err(KIND_CONNECTION_RESET));
        0
    });
    assert_eq!(walked.world, [0, 1]);
    assert_eq!(walked.status, 0);
    assert_eq!(
        walked.lines,
        format!("  reset at {UNKNOWN} in net::write_bytes\n")
    );
}

/// D-1836, D-2216, D-2220, D-2234: a delayed piece is in flight until the
/// case's clock reaches the end of its delay. The write returns at once;
/// the read waits for the piece, the case idles, the delay's timer fires
/// and serves the read, and the clock reads 100 ms. Nothing is left
/// pending, and the delay counts no decision.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_delayed_piece_arrives_when_its_timer_fires() {
    // The connect, the write's reset, its pieces, the delay of 100 ms, the
    // read's reset and its size.
    let walked = with_faults(Mode::Strict, vec![0, 0, 0, 3, 0, 0], |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let pair = number(&*client);
        assert_eq!(kind(&client.write(me, b"hello").unwrap()), Ok(()));
        assert_eq!(
            flow(&case, pair, Side::Server).0,
            0,
            "the piece is in flight"
        );
        assert_eq!(case.timers_pending(), 1);
        assert_eq!(case.clock(), 0);
        assert_eq!(read_of(me, &*server, 64), Ok(Some(b"hello".to_vec())));
        assert_eq!(case.clock(), 100_000_000);
        assert_eq!(case.timers_pending(), 0);
        0
    });
    assert_eq!(walked.world, [0, 0, 0, 3, 0, 0]);
    assert_eq!((walked.status, walked.decisions), (0, 0));
    assert_eq!(
        walked.lines,
        format!("  delay at {UNKNOWN} in net::write_bytes: piece 1 arrives after 100ms\n")
    );
}

/// D-1185, D-2220, D-2234: delays keep the order of the data. The first
/// piece of a write is delayed by 1 s and the second by 1 ms: the second's
/// timer fires first, but its piece waits in flight behind the first, and
/// both arrive when the first's timer fires. A write behind them with no
/// delay waits in flight with them, and the end of the stream that a
/// `shutdown_write` queues comes after all of it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_delays_keep_the_order_and_the_end_comes_after() {
    // The connect; the first write's reset, its two pieces and their
    // delays of 1 s and 1 ms; the second write's reset and its delay of
    // none; the read's reset and its size; the second read's reset.
    let world = vec![0, 0, 1, 4, 1, 0, 0, 0, 0, 0];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let pair = number(&*client);
        assert_eq!(kind(&client.write(me, b"abcd").unwrap()), Ok(()));
        assert_eq!(kind(&client.write(me, b"e").unwrap()), Ok(()));
        assert_eq!(kind(&client.shutdown_write(me).unwrap()), Ok(()));
        assert_eq!(flow(&case, pair, Side::Server).0, 0, "all is in flight");
        assert_eq!(case.timers_pending(), 2);
        assert_eq!(read_of(me, &*server, 64), Ok(Some(b"abcde".to_vec())));
        assert_eq!(case.clock(), 1_000_000_000, "the first piece's delay");
        assert_eq!(read_of(me, &*server, 64), Ok(None));
        0
    });
    assert_eq!(walked.world, world);
    assert_eq!(walked.status, 0);
    assert_eq!(walked.decisions, 1, "the decision before the second piece");
    assert_eq!(
        walked.lines,
        format!(
            "  pieces at {UNKNOWN} in net::write_bytes: 4 bytes in 2 pieces\n  \
             delay at {UNKNOWN} in net::write_bytes: piece 1 arrives after 1s\n  \
             delay at {UNKNOWN} in net::write_bytes: piece 2 arrives after 1ms\n"
        )
    );
}

/// D-2219, D-2220, D-2234: a close drops what is in flight to its end as
/// unread, so the peer is reset, and the timer of the dropped piece is
/// cancelled: the case's clock never moves to it. A close's reset comes
/// after the pieces in flight to the reset end, which arrive first.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_close_drops_pieces_in_flight_and_cancels_their_timers() {
    // The connect, the write's reset, its delay of 10 s.
    let walked = with_faults(Mode::Strict, vec![0, 0, 5], |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&client.write(me, b"x").unwrap()), Ok(()));
        assert_eq!(case.timers_pending(), 1);
        assert_eq!(kind(&server.close()), Ok(()));
        assert_eq!(case.timers_pending(), 0, "the dropped piece's timer");
        assert_eq!(read_of(me, &*client, 64), Err(KIND_CONNECTION_RESET));
        assert_eq!(case.clock(), 0);
        0
    });
    assert_eq!((walked.world, walked.status), (vec![0, 0, 5], 0));
    // The connect; the server's write of one byte, its reset and its delay;
    // the client's write, its reset, its pieces and its delay of 10 ms; the
    // server's read's size, after its piece arrived.
    let world = vec![0, 0, 0, 0, 0, 2, 0];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        assert_eq!(kind(&server.write(me, b"z").unwrap()), Ok(()));
        assert_eq!(kind(&client.write(me, b"ab").unwrap()), Ok(()));
        // The client leaves "z" unread: the server is reset, after "ab".
        assert_eq!(kind(&client.close()), Ok(()));
        assert_eq!(read_of(me, &*server, 64), Ok(Some(b"ab".to_vec())));
        assert_eq!(case.clock(), 10_000_000);
        assert_eq!(read_of(me, &*server, 64), Err(KIND_CONNECTION_RESET));
        0
    });
    assert_eq!((walked.world, walked.status), (world, 0));
}

/// D-2045, D-2220: without `with_network_faults` nothing draws a fault, so
/// a world recorded without it replays unchanged: `[1, 0]` is the pieces
/// and the read's size, and the same world with the faults is a refusal.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_are_never_drawn_without_the_setting() {
    for faults in [false, true] {
        let runtime = testing::tuned(1, false, true);
        let domain = Domain::new();
        let walked = walked_on(
            &runtime,
            &domain,
            Mode::Strict,
            vec![1, 0],
            true,
            faults,
            |me| {
                let case = case_of(me);
                let listener = listening(me, &case, "localhost", 0);
                let port = i64::from(listener.port());
                let Ok(client) = case
                    .net_connect(me, "localhost", port)
                    .expect("not cancelled")
                else {
                    return 1;
                };
                let server = listener.accept(me).unwrap().unwrap();
                assert_eq!(kind(&client.write(me, b"hello").unwrap()), Ok(()));
                assert_eq!(read_up_to(me, &*server, 5), b"hello");
                0
            },
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0);
        let lines = if faults {
            format!("  refused at {UNKNOWN} in net::connect\n")
        } else {
            format!("  pieces at {UNKNOWN} in net::write_bytes: 5 bytes in 2 pieces\n")
        };
        assert_eq!(walked.lines, lines, "faults {faults}");
        assert_eq!(walked.value, i64::from(faults), "faults {faults}");
        assert_eq!(walked.status, 0, "faults {faults}");
    }
}

/// D-2220: what is in flight arrives in order: a piece arrives when it is
/// due and every piece before it has arrived, a piece behind a delayed one
/// waits with it, and the finish's flush lets all of it arrive.
#[test]
fn case_net_pure_pieces_in_flight_arrive_in_order() {
    let mut flow = Flow::default();
    assert_eq!(flow.put(b"ab", None, false), Put::Arrived);
    assert_eq!(flow.put(b"cd", None, true), Put::Delayed(0));
    assert_eq!(flow.put(b"e", Some(0), false), Put::Held, "into its piece");
    assert_eq!(flow.put(b"fg", None, true), Put::Delayed(1));
    assert_eq!(flow.put(b"h", None, false), Put::Held, "behind them");
    assert_eq!(flow.unread(), 8);
    assert!(!flow.arrive(1), "the second waits for the first");
    assert!(flow.arrive(0));
    assert_eq!(flow.data.iter().copied().collect::<Vec<u8>>(), b"abcdefgh");
    assert!(flow.in_flight.is_empty());
    assert!(!flow.arrive(0), "a piece no longer in flight moves nothing");
    assert_eq!(flow.put(b"i", None, true), Put::Delayed(3));
    assert_eq!(flow.put(b"j", None, false), Put::Held);
    assert!(flow.flush());
    assert_eq!(flow.unread(), 10);
    assert!(flow.in_flight.is_empty());
    assert!(flow.drop_unread());
    assert!(!flow.drop_unread());
}

/// The pieces in flight in the direction of the connection `pair` that
/// `side` reads.
fn in_flight(case: &CaseRef, pair: u64, side: Side) -> usize {
    let mut net = case.net.lock();
    net.pairs
        .get_mut(&pair)
        .expect("the connection is there")
        .read_by(side)
        .in_flight
        .len()
}

/// D-2220: a harsh reset drops what is in flight in both directions with
/// what arrived. The client's `hello` is delayed by 10 s and the server's
/// `hi` arrived; a reset drawn at the client's read drops both and cancels
/// the delay's timer, so the case's clock stays at 0, and both ends then
/// fail every read and write with the reset, drawing nothing.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_reset_drops_the_pieces_in_flight_both_ways() {
    // The connect; the client's write's reset, its pieces and its delay of
    // 10 s; the server's write's reset, its pieces and its delay; the
    // client's read's reset.
    let world = vec![0, 0, 0, 5, 0, 0, 0, 1];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let pair = number(&*client);
        assert_eq!(kind(&client.write(me, b"hello").unwrap()), Ok(()));
        assert_eq!(kind(&server.write(me, b"hi").unwrap()), Ok(()));
        assert_eq!(in_flight(&case, pair, Side::Server), 1);
        assert_eq!(flow(&case, pair, Side::Client).0, 2);
        assert_eq!(case.timers_pending(), 1);
        assert_eq!(read_of(me, &*client, 64), Err(KIND_CONNECTION_RESET));
        assert_eq!(case.timers_pending(), 0, "the delay's timer is cancelled");
        for side in [Side::Client, Side::Server] {
            assert_eq!(
                (flow(&case, pair, side).0, in_flight(&case, pair, side)),
                (0, 0),
                "{side:?} reads nothing"
            );
        }
        for end in [&client, &server] {
            assert_eq!(read_of(me, &**end, 64), Err(KIND_CONNECTION_RESET));
            let wrote = end.write(me, b"x").unwrap();
            assert_eq!(kind(&wrote), Err(KIND_CONNECTION_RESET));
        }
        assert_eq!(case.clock(), 0);
        0
    });
    assert_eq!((walked.world, walked.status), (world, 0));
    assert_eq!(
        walked.lines,
        format!(
            "  delay at {UNKNOWN} in net::write_bytes: piece 1 arrives after 10s\n  \
             reset at {UNKNOWN} in net::read_bytes\n"
        )
    );
}

/// D-2220: a reset drawn by one fiber wakes the waiters of the connection
/// that other fibers park: a read of the server that waits for data, a
/// write of the server that waits for room and a write that waits for the
/// turn behind it. Each fails with the reset, and no turn stays held.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_reset_wakes_the_waiters_of_other_fibers() {
    const SENT: usize = 100_000;
    let ends: Ends = Arc::default();
    let seen = Arc::clone(&ends);
    // The connect; the read's reset; the first write's reset, its pieces
    // and its delay; the second write's reset; the body's write's reset.
    let world = vec![0, 0, 0, 0, 0, 0, 1];
    let mut record = world.clone();
    // Two decisions among the fibers that the reset woke.
    record.extend([0, 0]);
    let walked = with_faults(Mode::Strict, world, move |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let id = number(&*client);
        let scope = open_scope(me);
        let (reader, got) = (Arc::clone(&server), Arc::clone(&seen));
        release(spawn_into(me, scope, move |fiber| {
            let read = reader.read(fiber, 10).unwrap();
            got.lock().push(("read", kind(&read)));
            0
        }));
        yield_until(me, || flow(&case, id, Side::Server).1 == 1);
        let (writer, got) = (Arc::clone(&server), Arc::clone(&seen));
        release(spawn_into(me, scope, move |fiber| {
            let wrote = writer.write(fiber, &pattern(SENT, 3)).unwrap();
            got.lock().push(("room", kind(&wrote)));
            0
        }));
        yield_until(me, || flow(&case, id, Side::Client).3 == 1);
        let (writer, got) = (Arc::clone(&server), Arc::clone(&seen));
        release(spawn_into(me, scope, move |fiber| {
            let wrote = writer.write(fiber, b"x").unwrap();
            got.lock().push(("turn", kind(&wrote)));
            0
        }));
        yield_until(me, || flow(&case, id, Side::Client).2 == 1);
        assert_eq!(
            waits_of(&case),
            [WaitOp::ReadBytes, WaitOp::WriteBytes, WaitOp::WriteBytes]
        );
        let wrote = client.write(me, b"abc").unwrap();
        assert_eq!(kind(&wrote), Err(KIND_CONNECTION_RESET));
        assert!(close_scope(me, scope));
        for side in [Side::Client, Side::Server] {
            assert_eq!(flow(&case, id, side), (0, 0, 0, 0, false), "{side:?}");
            assert_eq!(read_turn(&case, id, side), (0, 0, false), "{side:?}");
        }
        0
    });
    let mut ends = ends.lock().clone();
    ends.sort_unstable();
    let reset = Err(KIND_CONNECTION_RESET);
    assert_eq!(ends, [("read", reset), ("room", reset), ("turn", reset)]);
    assert_eq!((walked.world, walked.status), (record, 0));
    assert_eq!(
        walked.lines,
        format!("  reset at {UNKNOWN} in net::write_bytes\n")
    );
}

/// D-1843, D-2220, D-2233: a delayed write of more than 64 KiB waits for
/// room, since what is in flight counts as unread. Its first 64 KiB go in
/// flight as one piece; the write waits in `net::write_bytes`; when the
/// delay's timer fires the piece arrives, the reader makes room, and the
/// rest of the piece follows at once, with no delay of its own. Every byte
/// arrives in order, and the case's clock reads the one delay.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_delayed_write_over_64_kib_waits_for_room() {
    const SENT: usize = 100_000;
    // The connect; the write's reset, its pieces and its delay of 100 ms;
    // the reset and the size of each of the two reads.
    let world = vec![0, 0, 0, 3, 0, 0, 0, 0];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let id = number(&*client);
        let scope = open_scope(me);
        let writer = Arc::clone(&client);
        release(spawn_into(me, scope, move |fiber| {
            let wrote = writer.write(fiber, &pattern(SENT, 3)).unwrap();
            assert_eq!(kind(&wrote), Ok(()));
            0
        }));
        yield_until(me, || flow(&case, id, Side::Server).3 == 1);
        assert_eq!(waits_of(&case), [WaitOp::WriteBytes]);
        assert_eq!(
            (
                flow(&case, id, Side::Server).0,
                in_flight(&case, id, Side::Server)
            ),
            (0, 1),
            "the first 64 KiB are in flight"
        );
        assert_eq!(case.clock(), 0);
        let got = read_up_to(me, &*server, SENT);
        assert!(close_scope(me, scope));
        assert_eq!(got, pattern(SENT, 3));
        assert_eq!(case.clock(), 100_000_000);
        assert_eq!(case.timers_pending(), 0);
        0
    });
    assert_eq!(walked.status, 0);
    assert_eq!(walked.world, world);
    assert_eq!(
        walked.lines,
        format!("  delay at {UNKNOWN} in net::write_bytes: piece 1 arrives after 100ms\n")
    );
}

/// D-1000, D-2220: a read that waits for a delayed piece and is cancelled
/// takes nothing: the piece stays in flight and the read turn is free. The
/// next read waits for the piece and gets it when the delay's timer fires.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_cancelled_read_leaves_the_piece_in_flight() {
    // The connect; the write's reset, its pieces and its delay of 10 s; the
    // cancelled read's reset; the next read's reset and its size.
    let world = vec![0, 0, 0, 5, 0, 0, 0];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let id = number(&*client);
        assert_eq!(kind(&client.write(me, b"late").unwrap()), Ok(()));
        let inner = open_scope(me);
        let state = me.conc.innermost_scope().expect("the scope is open");
        let reader = Arc::clone(&server);
        let cancelled = member(me, inner, move |fiber| reader.read(fiber, 10));
        yield_until(me, || flow(&case, id, Side::Server).1 == 1);
        cancel::cancel(&state);
        drop(state);
        assert!(close_scope(me, inner));
        assert_eq!(*cancelled.lock(), Some(true));
        assert_eq!(in_flight(&case, id, Side::Server), 1, "it took nothing");
        assert_eq!(read_turn(&case, id, Side::Server), (0, 0, false));
        assert_eq!((case.clock(), case.timers_pending()), (0, 1));
        assert_eq!(read_of(me, &*server, 10), Ok(Some(b"late".to_vec())));
        assert_eq!((case.clock(), case.timers_pending()), (10_000_000_000, 0));
        0
    });
    assert_eq!(walked.status, 0);
    assert_eq!(walked.world, world);
}

/// D-2220, D-2225: a closed listener resets the connections it never
/// accepted and drops what is in flight to them, cancelling the delay's
/// timer, so the case's clock never moves to it.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_a_closed_listener_drops_the_pieces_in_flight() {
    // The connect; the write's reset, its pieces and its delay of 10 s.
    let world = vec![0, 0, 0, 5];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let listener = listening(me, &case, "localhost", 0);
        let client = connected(me, &case, "localhost", listener.port());
        assert_eq!(kind(&client.write(me, b"abc").unwrap()), Ok(()));
        assert_eq!((unaccepted(&case), case.timers_pending()), (1, 1));
        assert_eq!(listener.close().map_err(|error| error.kind), Ok(()));
        assert_eq!(case.timers_pending(), 0, "the delay's timer is cancelled");
        assert_eq!(read_of(me, &*client, 10), Err(KIND_CONNECTION_RESET));
        assert_eq!(case.clock(), 0);
        0
    });
    assert_eq!((walked.world, walked.status), (world, 0));
}

/// D-2217, D-2220, D-2231: a delay is drawn only for a piece that is
/// delivered.
/// At the decision before the second piece of a write, the world lets a
/// second fiber act, which closes the reading end; the write then fails
/// with the reset, and the record holds no delay for the second piece.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_no_delay_is_drawn_for_a_piece_that_fails() {
    // The connect; the write's reset, its two pieces and the first one's
    // delay; the decision before the second piece, which lets fiber 2 act.
    let world = vec![0, 0, 1, 0, 1];
    let walked = with_faults(Mode::Strict, world.clone(), |me| {
        let case = case_of(me);
        let (client, server) = joined(me, &case);
        let scope = open_scope(me);
        let closer = Arc::clone(&server);
        release(spawn_into(me, scope, move |_| {
            assert_eq!(closer.close().map_err(|error| error.kind), Ok(()));
            0
        }));
        let wrote = client.write(me, b"abcd").unwrap();
        assert_eq!(kind(&wrote), Err(KIND_CONNECTION_RESET));
        assert!(close_scope(me, scope));
        0
    });
    assert_eq!((walked.world, walked.status), (world, 0));
    assert_eq!(
        walked.lines,
        format!(
            "  pieces at {UNKNOWN} in net::write_bytes: 4 bytes in 2 pieces\n  \
             switch at {UNKNOWN} in net::write_bytes: fiber 2 acts (spawned at {UNKNOWN})\n"
        )
    );
}

/// D-2217, D-2231: a peer that closes between two pieces of a write fails
/// the write with a reset at the next piece, and the pieces before stay
/// delivered, whatever the write's length. A write of 9 bytes in three
/// pieces, `abc`, `def`, `ghi`; at the decision before the second piece
/// the world lets the reader act, which reads the first piece and closes
/// with nothing unread; the write then fails with kind 9, and no fault is
/// drawn, since `with_network_faults` is not in force.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_peer_that_closes_between_pieces_resets_the_write() {
    for threads in THREADS {
        let got: Arc<Mutex<Option<Read>>> = Arc::default();
        let seen = Arc::clone(&got);
        // The write's three pieces, the decision before the second piece,
        // which lets fiber 2 act, and its read's size.
        let world = vec![2, 1, 0];
        let walked = on_a_root_in(threads, Mode::Strict, world.clone(), true, move |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let scope = open_scope(me);
            let reader = Arc::clone(&server);
            release(spawn_into(me, scope, move |fiber| {
                *seen.lock() = Some(read_of(fiber, &*reader, 64));
                assert_eq!(reader.close().map_err(|error| error.kind), Ok(()));
                0
            }));
            let wrote = client.write(me, b"abcdefghi").unwrap();
            assert_eq!(kind(&wrote), Err(KIND_CONNECTION_RESET));
            assert!(close_scope(me, scope));
            0
        });
        assert_eq!(
            *got.lock(),
            Some(Ok(Some(b"abc".to_vec()))),
            "the first piece stays delivered, at {threads} workers"
        );
        assert_eq!(
            (walked.world, walked.status),
            (world, 0),
            "at {threads} workers"
        );
        assert_eq!(
            walked.lines,
            format!(
                "  pieces at {UNKNOWN} in net::write_bytes: 9 bytes in 3 pieces\n  \
                 switch at {UNKNOWN} in net::write_bytes: fiber 2 acts (spawned at {UNKNOWN})\n"
            ),
            "at {threads} workers"
        );
    }
}

/// D-2220, D-2234: the delays of `with_network_faults`, in the order of
/// their choices, from no delay to 60 s of the case's clock, and the spans
/// that a `delay` line writes. This test pins the table's order, its
/// nanoseconds and its spans; the UI test
/// `tests/ui/13-tooling/property/network_delay_spans` pins the other side,
/// that `duration::show` gives these spans for these nanoseconds: `60s`,
/// not `1m`.
#[test]
fn case_net_pure_the_delays_and_their_spans() {
    let spans: Vec<&str> = DELAYS.iter().map(|&(_, span)| span).collect();
    assert_eq!(spans, ["0s", "1ms", "10ms", "100ms", "1s", "10s", "60s"]);
    let nanos: Vec<i128> = DELAYS.iter().map(|&(nanos, _)| nanos).collect();
    assert_eq!(
        nanos,
        [
            0,
            1_000_000,
            10_000_000,
            100_000_000,
            1_000_000_000,
            10_000_000_000,
            60_000_000_000
        ]
    );
}

/// D-2051, D-2220, D-2222: the finish lets what is in flight arrive. A
/// fiber outside the case reads a connection whose piece is delayed by
/// 10 s, and waits; the case ends with the piece in flight, and the
/// finish's flush serves the read at once. A later write arrives with no
/// delay.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_faults_the_finish_lets_the_pieces_in_flight_arrive() {
    let runtime = testing::tuned(1, false, true);
    let domain = Domain::new();
    let ends: Arc<Mutex<Option<(Joined, CaseRef)>>> = Arc::default();
    let reads: Arc<Mutex<Vec<Read>>> = Arc::default();
    let outside = {
        let (ends, seen) = (Arc::clone(&ends), Arc::clone(&reads));
        testing::start_root_with(&runtime, &detached_tests::config(&domain), move |me| {
            let ((client, server), case) = loop {
                let taken = ends.lock().take();
                if let Some(shared) = taken {
                    break shared;
                }
                testing::yield_turn(me);
            };
            assert!(property::case_ref(me).is_none(), "outside the case");
            seen.lock().push(read_of(me, &*server, 64));
            assert_eq!(kind(&client.write(me, b"next").unwrap()), Ok(()));
            let id = number(&*client);
            assert_eq!(in_flight(&case, id, Side::Server), 0, "nothing in flight");
            seen.lock().push(read_of(me, &*server, 64));
            drop((client, server, case));
            0
        })
    };
    let shared = Arc::clone(&ends);
    // The connect; the write's reset, its pieces and its delay of 10 s.
    let world = vec![0, 0, 0, 5];
    let walked = walked_on(
        &runtime,
        &domain,
        Mode::Strict,
        world.clone(),
        true,
        true,
        move |me| {
            let case = case_of(me);
            let (client, server) = joined(me, &case);
            let id = number(&*client);
            assert_eq!(kind(&client.write(me, b"late").unwrap()), Ok(()));
            *shared.lock() = Some(((client, server), case.clone()));
            yield_until(me, || flow(&case, id, Side::Server).1 == 1);
            assert_eq!((case.clock(), in_flight(&case, id, Side::Server)), (0, 1));
            0
        },
    );
    let outcome = outside
        .recv_timeout(testing::hang())
        .expect("the outside root hung");
    runtime.shutdown();
    assert_eq!(outcome, EntryOutcome::Returned(0));
    assert_eq!(domain.live_objects(), 0);
    assert_eq!(
        *reads.lock(),
        [Ok(Some(b"late".to_vec())), Ok(Some(b"next".to_vec()))]
    );
    assert_eq!((walked.world, walked.status), (world, 0));
}

// ---------------------------------------------------------------------
// Drains and the finish's fallback while fibers wait on the network
// (D-2050, D-2051, D-2058, D-2222, D-2223)

/// How many fibers wait anywhere in the network of `case`, and how many
/// turns of its connections are held: the FIFOs of accepts and connects of
/// its listeners, and the FIFOs of readers and writers of each direction of
/// its connections, for a turn, for data or for room.
fn waiters(case: &CaseRef) -> (usize, usize) {
    let mut net = case.net.lock();
    let mut waiting = net
        .listeners
        .values_mut()
        .map(|listening| {
            let accepts = listening.queue(Queue::Accepts).len();
            accepts.saturating_add(listening.queue(Queue::Connects).len())
        })
        .fold(0_usize, usize::saturating_add);
    let mut turns = 0_usize;
    for pair in net.pairs.values() {
        for flow in [&pair.up, &pair.down] {
            for queue in [&flow.readers, &flow.starved, &flow.writers, &flow.room] {
                waiting = waiting.saturating_add(queue.len());
            }
            turns = turns
                .saturating_add(usize::from(flow.reading))
                .saturating_add(usize::from(flow.busy));
        }
    }
    (waiting, turns)
}

/// The fibers that wait on the network in the drain tests, one of each
/// kind of wait (D-2223), and whether each one's wait gave back
/// `Cancelled`, in spawn order: an accept on a listener that no client
/// reaches, the 129th connect to a listener that never accepts, a read of
/// the client that holds the read turn and waits for data, a write of
/// 100,000 bytes that put in 64 KiB and waits for room, a write and a
/// `shutdown_write` that wait for the turn behind it, and a read that
/// waits for the read turn. `spawn` starts each one as a member of the
/// case, and the next is spawned only once it waits.
struct Waiting {
    /// The listener of the accept.
    quiet: Arc<dyn CaseListener>,
    /// The listener whose backlog is full, and the clients that fill it,
    /// held so that they stay open until the waiters are read.
    _full: (Arc<dyn CaseListener>, Vec<Box<dyn CaseConnection>>),
    /// The connection of the reads and writes, client and server.
    ends: Joined,
    /// Whether each waiter's wait was cancelled, `None` until it ended.
    cancelled: Vec<Arc<Mutex<Option<bool>>>>,
}

/// The waits of [`Waiting`]'s fibers, in the order they are spawned.
const WAITS: [WaitOp; 7] = [
    WaitOp::Accept,
    WaitOp::Connect,
    WaitOp::ReadBytes,
    WaitOp::WriteBytes,
    WaitOp::WriteBytes,
    WaitOp::ShutdownWrite,
    WaitOp::ReadBytes,
];

impl Waiting {
    /// Opens the listeners and the connection in the case of `me`, then
    /// starts the waiters with `spawn`, which gives back the flag of the
    /// one it started, and lets each one wait before the next.
    fn start(
        me: &ExecCtx,
        spawn: impl Fn(Box<dyn FnOnce(&ExecCtx) -> bool + Send>) -> Arc<Mutex<Option<bool>>>,
    ) -> Self {
        let case = case_of(me);
        let quiet = listening(me, &case, "localhost", 0);
        let full = listening(me, &case, "localhost", 0);
        let clients: Vec<_> = (0..BACKLOG)
            .map(|_| connected(me, &case, "localhost", full.port()))
            .collect();
        let (client, server) = joined(me, &case);
        let id = number(&*client);
        let mut cancelled = Vec::new();
        let accepting = Arc::clone(&quiet);
        cancelled.push(spawn(Box::new(move |fiber| {
            accepting.accept(fiber).is_err()
        })));
        yield_until(me, || waiting(&case, Queue::Accepts) == 1);
        let (connecting, port) = (case.clone(), i64::from(full.port()));
        cancelled.push(spawn(Box::new(move |fiber| {
            connecting.net_connect(fiber, "localhost", port).is_err()
        })));
        yield_until(me, || waiting(&case, Queue::Connects) == 1);
        let reader = Arc::clone(&client);
        cancelled.push(spawn(Box::new(move |fiber| {
            reader.read(fiber, 10).is_err()
        })));
        yield_until(me, || read_turn(&case, id, Side::Client) == (0, 1, true));
        let writer = Arc::clone(&client);
        cancelled.push(spawn(Box::new(move |fiber| {
            writer.write(fiber, &pattern(100_000, 3)).is_err()
        })));
        yield_until(me, || flow(&case, id, Side::Server).3 == 1);
        let writer = Arc::clone(&client);
        cancelled.push(spawn(Box::new(move |fiber| {
            writer.write(fiber, b"x").is_err()
        })));
        yield_until(me, || flow(&case, id, Side::Server).2 == 1);
        let shutting = Arc::clone(&client);
        cancelled.push(spawn(Box::new(move |fiber| {
            shutting.shutdown_write(fiber).is_err()
        })));
        yield_until(me, || flow(&case, id, Side::Server).2 == 2);
        let reader = Arc::clone(&client);
        cancelled.push(spawn(Box::new(move |fiber| {
            reader.read(fiber, 10).is_err()
        })));
        yield_until(me, || read_turn(&case, id, Side::Client) == (1, 1, true));
        assert_eq!(waits_of(&case), WAITS, "every waiter waits");
        Self {
            quiet,
            _full: (full, clients),
            ends: (client, server),
            cancelled,
        }
    }

    /// What the waiters left once every one has ended: the waiters and held
    /// turns of [`waiters`], the connections unaccepted, the connections of
    /// the case, the bytes that the server has not read, whether the
    /// client's end is shut, and whether each wait was cancelled.
    fn left(&self, case: &CaseRef) -> Left {
        let id = number(&*self.ends.0);
        Left {
            waiters: waiters(case),
            unaccepted: unaccepted(case),
            pairs: pairs(case),
            unread: flow(case, id, Side::Server).0,
            shut: shut(case, id, Side::Client),
            cancelled: self.cancelled.iter().map(|seen| *seen.lock()).collect(),
        }
    }
}

/// What a drain from outside the case left: what [`Waiting::left`]
/// reads, the case's ending and its mode.
type Drained = (Left, Option<Ending>, CaseMode);

/// What [`Waiting::left`] reads.
#[derive(Debug, PartialEq, Eq)]
struct Left {
    waiters: (usize, usize),
    unaccepted: usize,
    pairs: usize,
    unread: usize,
    shut: bool,
    cancelled: Vec<Option<bool>>,
}

impl Left {
    /// What every drain leaves (D-1000, D-2223): no waiter and no held turn
    /// in the simulation; the 128 connections that the cancelled connect
    /// queued behind, unaccepted, and no connection made for it, so the case
    /// holds those 128 and the connection of the reads and writes; the
    /// 64 KiB that the cancelled write put in, its prefix; the client's end
    /// not shut by the cancelled `shutdown_write`; and every wait cancelled.
    /// The cancelled accept and reads had nothing to take, so that they take
    /// nothing is pinned by the tests of a single cancelled wait above and
    /// by the loom models of the network, not here.
    fn drained() -> Self {
        Self {
            waiters: (0, 0),
            unaccepted: BACKLOG,
            pairs: BACKLOG + 1,
            unread: BLOCK,
            shut: false,
            cancelled: vec![Some(true); WAITS.len()],
        }
    }
}

/// Whether the end `side` of the connection `pair` of `case` is shut.
fn shut(case: &CaseRef, pair: u64, side: Side) -> bool {
    case.net
        .lock()
        .pairs
        .get(&pair)
        .expect("the connection is there")
        .end(side)
        .shut
}

/// Closes `scope`, which a cancellation of a scope around it reached: the
/// close waits for the scope's fibers and then raises that cancellation,
/// so the fiber is unwinding afterwards.
fn close_cancelled(me: &ExecCtx, scope: Word) {
    assert!(!close_scope(me, scope), "the cancelled scope raised");
    assert!(unwinding(me), "the close raised the cancellation");
}

/// Spawns into `scope` a member that runs `wait`, which tells whether
/// its wait gave back `Cancelled`, records that, and then raises the
/// cancellation, as a kernel does.
fn member_in(
    me: &ExecCtx,
    scope: Word,
    wait: Box<dyn FnOnce(&ExecCtx) -> bool + Send>,
) -> Arc<Mutex<Option<bool>>> {
    let cancelled: Arc<Mutex<Option<bool>>> = Arc::default();
    let seen = Arc::clone(&cancelled);
    release(spawn_into(me, scope, move |fiber| {
        let was = wait(fiber);
        *seen.lock() = Some(was);
        if was {
            raise(fiber);
        }
        0
    }));
    cancelled
}

/// Spawns from `me`, in its case, a detached member that runs `wait` as
/// [`member_in`] does.
fn detached_member(
    me: &ExecCtx,
    wait: Box<dyn FnOnce(&ExecCtx) -> bool + Send>,
) -> Arc<Mutex<Option<bool>>> {
    let cancelled: Arc<Mutex<Option<bool>>> = Arc::default();
    let seen = Arc::clone(&cancelled);
    detach(me, move |fiber| {
        let was = wait(fiber);
        *seen.lock() = Some(was);
        if was {
            raise(fiber);
        }
        0
    });
    cancelled
}

/// D-1838, D-2049, D-2050, D-2223, D-1000: a case in which every fiber
/// waits on the network is deadlocked, and its ending drains it while they
/// wait. Seven members wait, one in each kind of wait of the network, and
/// the body's fiber waits in a second accept. Every wait is woken as
/// cancelled and leaves its FIFO, so once the members have ended nothing
/// waits in the simulation and no turn is held: the cancelled connect made
/// no connection, the cancelled write left the prefix it put in, and the
/// cancelled `shutdown_write` did not shut ([`Left::drained`]). The report
/// has a line for each of the eight waits.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_a_deadlock_drains_every_wait_of_the_network() {
    for threads in THREADS {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let seen: Arc<Mutex<Option<Left>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let ended = ended_case(&runtime, &domain, move |me| {
            let case = case_of(me);
            let scope = open_scope(me);
            let waiting = Waiting::start(me, |wait| member_in(me, scope, wait));
            assert!(matches!(waiting.quiet.accept(me), Err(Cancelled)));
            close_cancelled(me, scope);
            *kept.lock() = Some(waiting.left(&case));
            drop(waiting);
        });
        let lines = [
            "net::accept",
            "net::accept",
            "net::connect",
            "net::read_bytes",
            "net::read_bytes",
            "net::shutdown_write",
            "net::write_bytes",
            "net::write_bytes",
        ]
        .map(|op| format!("\n  blocked in {op} at {UNKNOWN}"))
        .concat();
        assert_eq!(
            ended,
            (
                property::status::ENDED,
                format!("all fibers are blocked{lines}")
            ),
            "at {threads} workers"
        );
        assert_eq!(
            seen.lock().take(),
            Some(Left::drained()),
            "at {threads} workers"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2058, D-2050, D-2223, D-1000: a cancellation from outside the case,
/// while seven members wait on the network, one in each kind of wait, and
/// the body passes decisions, drains the case with no ending: every wait
/// is woken as cancelled and leaves its FIFO, so once the case's scope has
/// closed nothing waits in the simulation and no turn is held, the
/// cancelled connect made no connection, the cancelled write left its
/// prefix, the cancelled `shutdown_write` did not shut, and the case records
/// no ending.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_an_outside_cancellation_drains_the_waits_of_the_network() {
    for threads in THREADS {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let config = detached_tests::config(&domain);
        let ready = Arc::new(AtomicBool::new(false));
        let seen: Arc<Mutex<Option<Drained>>> = Arc::default();
        let (signal, kept) = (Arc::clone(&ready), Arc::clone(&seen));
        let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
            let outer = open_scope(me);
            let outer_state = me.conc.innermost_scope().expect("the scope is open");
            let child = spawn_into(me, outer, move |fiber| {
                assert!(property::start(fiber) > 0);
                property::begin(fiber, Mode::Generate, Vec::new(), 0, false, true);
                let scope = open_scope(fiber);
                property::enter_case(fiber);
                let case = case_of(fiber);
                let waiting = Waiting::start(fiber, |wait| member_in(fiber, scope, wait));
                signal.store(true, Ordering::SeqCst);
                while !testing::entry_check(fiber) {
                    case_hooks::decide_here(fiber, "test::op");
                    testing::yield_turn(fiber);
                }
                close_cancelled(fiber, scope);
                *kept.lock() = Some((waiting.left(&case), case.ending(), case.seen().mode));
                drop(waiting);
                // The fiber unwinds: its base frame ends the run that it
                // leaves open (D-2051).
                0
            });
            yield_until(me, || ready.load(Ordering::SeqCst));
            cancel::cancel(&outer_state);
            drop(outer_state);
            // The body returns: its own cancellation is no failure (D-671).
            assert!(close_scope(me, outer));
            release(child);
            0
        })
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
        assert!(matches!(outcome, EntryOutcome::Returned(_)), "{outcome:?}");
        assert_eq!(
            seen.lock().take(),
            Some((Left::drained(), None, CaseMode::Draining)),
            "at {threads} workers"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}

/// D-2051, D-2222, D-2223: the finish's fallback leaves no waiter in the
/// simulation. Seven detached members wait on the network, one in each
/// kind of wait, and an eighth waits in a wait that no cancellation breaks.
/// The finish cancels them all: the seven leave their FIFOs, the eighth
/// stays, and the fallback dissolves the case around it. Once the finish
/// has returned nothing waits in the simulation and no turn is held. The
/// member left behind is then let go: it finds its base cancelled, so an
/// accept of the dissolved case gives back `Cancelled` without waiting,
/// and the simulation still holds no waiter.
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
fn case_net_the_fallback_leaves_no_waiter_in_the_simulation() {
    for threads in THREADS {
        let runtime = testing::tuned(threads, false, true);
        let domain = Domain::new();
        let group = DetachedGroup::new();
        let config = detached_tests::config(&domain);
        let seen: Arc<Mutex<Vec<Left>>> = Arc::default();
        let kept = Arc::clone(&seen);
        let outcome = testing::start_root_in(&runtime, &config, &group, move |me| {
            assert!(property::start(me) > 0);
            property::begin(me, Mode::Generate, Vec::new(), 0, false, true);
            let case = case_of(me);
            let mailbox = Arc::new(testing::Mailbox::default());
            let started = Arc::new(AtomicBool::new(false));
            let late: Arc<Mutex<Option<bool>>> = Arc::default();
            let left_behind = listening(me, &case, "localhost", 0);
            let (wakes, starts, after) = (
                Arc::clone(&mailbox),
                Arc::clone(&started),
                Arc::clone(&late),
            );
            detach(me, move |member| {
                starts.store(true, Ordering::SeqCst);
                // A wait that no cancellation breaks: the finish's fallback
                // leaves the member behind.
                wakes.receive(member);
                let was = matches!(left_behind.accept(member), Err(Cancelled));
                *after.lock() = Some(was);
                if was {
                    raise(member);
                }
                0
            });
            yield_until(me, || started.load(Ordering::SeqCst));
            let waiting = Waiting::start(me, |wait| detached_member(me, wait));
            property::end_case(me);
            assert_eq!(
                case.seen().mode,
                CaseMode::Dissolved,
                "the fallback dissolved it"
            );
            assert!(case.finish_seen().dissolved);
            kept.lock().push(waiting.left(&case));
            mailbox.send(1, false);
            yield_until(me, || late.lock().is_some());
            let mut after = waiting.left(&case);
            after.cancelled.push(*late.lock());
            kept.lock().push(after);
            drop(waiting);
            property::end(me);
            1
        })
        .recv_timeout(testing::hang())
        .expect("the root fiber hung");
        assert_eq!(outcome, EntryOutcome::Returned(1), "at {threads} workers");
        let mut late = Left::drained();
        late.cancelled.push(Some(true));
        assert_eq!(
            *seen.lock(),
            [Left::drained(), late],
            "at {threads} workers"
        );
        runtime.shutdown();
        assert_eq!(domain.live_objects(), 0, "at {threads} workers");
    }
}
