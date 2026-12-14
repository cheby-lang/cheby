//! The simulated network of a controlled case (D-1842, D-2222): the
//! listeners and connections that `std::net`'s kernels serve inside a case
//! on a runtime, in memory, with no socket of the operating system.
//!
//! - **Where it lives** (D-2222): the case's [`CaseNet`] is the `net`
//!   field of its `CaseSched`, behind a lock of its own, taken after the
//!   case's or alone, and before the time's. No fiber is woken and no case
//!   lock is taken while it is held: an operation collects the waiters it
//!   settled and wakes them after it released the lock, and a fiber that
//!   waits parks with the lock, which its worker releases after the switch.
//!   The rest of the runtime reaches this code only through the table of
//!   D-2092 (`net_listen`, `net_connect`) and through the trait objects
//!   they make ([`CaseListener`], [`CaseConnection`]), whose vtables only
//!   this module builds, so an executable that never opens a case links
//!   none of it.
//! - **One owner of the state.** Every listener, its backlog, its waiting
//!   accepts and connects, and every connection's two ends are entries of
//!   [`CaseNet`], changed only under its lock, also in a dissolved case
//!   whose fibers run in parallel (D-2051, D-2222). A [`SimListener`] or a
//!   [`SimConnection`] holds the case and the number of its entry; the two
//!   ends of a connection share one entry and hold nothing of each other,
//!   and no entry holds a case object, so nothing the case holds keeps the
//!   case alive.
//! - **Hosts** (D-1842, D-2219, D-2225, D-2228): a host is only a name, and
//!   nothing is looked up ([`Host`]). IP literals compare as addresses in
//!   their canonical form, so `::ffff:127.0.0.1` is `127.0.0.1`; every
//!   other spelling is a name, compared without ASCII case and otherwise
//!   literally, so `localhost.`, `127.1` and `[::1]` are names that no
//!   listener has. `localhost`, `127.0.0.1` and `::1` are one host, and
//!   `0.0.0.0` and `::` are one wildcard, which accepts a connect to every
//!   name; a connect to the wildcard reaches only a listener on it. A
//!   wildcard and any other listener on one port are address in use (kind
//!   10), and so are two listeners on one host and port.
//! - **Ports** (D-2225): port 0 takes the next port of one counter per case
//!   that starts at [`FIRST_PORT`], never gives a port twice and skips the
//!   ports that a listener holds; past 65535 `listen` fails with kind 10.
//!   An explicit `listen` may take the port of a closed listener. A port
//!   outside 0 to 65535, or a host that is empty or holds U+0000, is kind
//!   13, as on the operating system's path (`net.md` §Addresses).
//! - **Connects and accepts** (D-1186, D-2219, D-2223, D-2225): a `connect`
//!   that finds no open listener is refused (kind 8). One that finds one
//!   completes at once: into the hands of the first waiting `accept`, else
//!   into the listener's backlog. With [`BACKLOG`] connections unaccepted
//!   it waits in the listener's FIFO of connects, with the wait site
//!   `net::connect`, until an `accept` takes one, which completes the
//!   first waiting connect into the backlog. An `accept` takes the backlog
//!   in FIFO order and waits, with the wait site `net::accept`, in the
//!   listener's FIFO of accepts while the backlog is empty. A waiter is
//!   served by whoever settles its header first; one that a cancellation
//!   won leaves its FIFO and has taken nothing (D-1000).
//! - **Closes** (D-1186, D-2225): a closed listener refuses later connects,
//!   resets the connections it never accepted, wakes the accepts that wait
//!   on it as closed (kind 12), refuses the connects that wait on it, and
//!   its `local_port` still answers. Dropping a listener or a connection
//!   that is still open acts as its close (the finalizer's close).
//! - **Data** (D-999, D-1843, D-2219, D-2225): each direction of a
//!   connection is a [`Flow`], bytes of the runtime, never Cheby objects.
//!   Reads take the direction's read turn one at a time, in the order they
//!   came, and wait in its FIFO of readers for it, with the wait site
//!   `net::read_bytes`, so they are served in that order, as the operating
//!   system's path serves them (D-1001). A read with the turn takes what is
//!   there, at most its limit and [`BLOCK`], and keeps the turn while it
//!   waits, with the same wait site, for data; it reads the end of the
//!   stream once the peer shut its writes or closed and the data before is
//!   read. A write puts in what fits under [`BLOCK`] unread and waits, with
//!   the wait site `net::write_bytes`, for a read to make room for the
//!   rest. Writes and `shutdown_write`s take the direction's turn one at a
//!   time, in the order they came, and wait in its FIFO of writers for it,
//!   so a write is never cut by another, and the end comes after the data
//!   written before it (D-1001, D-1185). A second `shutdown_write` does
//!   nothing and succeeds (D-2229). A `close` with unread data resets the
//!   peer, which first reads the data that had arrived and then fails with
//!   kind 9 (D-2219); a write after the peer closed, or after the end's own
//!   `shutdown_write`, is kind 9, as on the operating system's path. An
//!   empty write fails only on a closed end, with kind 12, as on that path,
//!   which makes no system call for it, also after a fault's reset
//!   (D-2230). A cancelled read or accept has taken nothing, and a
//!   cancelled write may have sent a prefix (D-1000). Every waiter is woken
//!   after the lock is released, and looks again: whoever settles its
//!   header first, a server or a cancellation, wins it, and it leaves its
//!   FIFO either way (D-2223).
//! - **What every case draws** (D-1843, D-2216, D-2217, D-2224): a read
//!   that finds data draws how much of it it takes, among
//!   `n = min(unread, max(limit, 1), 64 KiB)` candidates, choice `c`
//!   giving `n - c` bytes, under its read turn; a write that is not empty
//!   draws, once it holds the turn, into how many even pieces, at most
//!   `min(length, 8)`, it splits its data, the first `length % count`
//!   pieces one byte longer than the others (D-2232), and delivers them in
//!   order, with a `net::write_bytes` decision before each piece after the
//!   first, which lets the other fibers see the pieces one by one. A peer
//!   that closes between two pieces fails the write with kind 9 at the next
//!   piece, and the pieces before stay delivered (D-2231). Both are recorded and
//!   not counted ([`super::CaseSched::network_choice`]), taken under the case's
//!   lock with this one released, and choice 0, a full read or one piece,
//!   writes no world line; any other writes `short read` or `pieces`
//!   (D-2216). A dissolved case draws nothing.
//! - **Faults** (D-1843, D-2216, D-2220): under `with_network_faults`,
//!   which the case's `faults` reads ([`super::CaseSched::fault_choice`]),
//!   three more choices, recorded and not counted, whose choice 0 is no
//!   fault. A `connect` that finds a listener may be refused (`refused`).
//!   A `read_bytes` or a `write_bytes` that is not empty may draw a reset
//!   at its entry while its end is open (`reset`): the reset is harsh, so
//!   both ends are reset, the bytes in flight and unread in both directions
//!   are dropped, and the operation and every later read or write on either
//!   end fail with kind 9, an empty write excepted (D-2230), while a
//!   `close` still succeeds. Each delivered piece of a write draws a delay
//!   of 0, 1 ms, 10 ms, 100 ms, 1 s, 10 s or 60 s of the case's clock
//!   (`delay`): a delayed piece goes in flight,
//!   with a timer of the case whose operation is `net::write_bytes`, and
//!   the pieces written behind it wait in flight with it, so the order is
//!   kept; what is in flight counts toward [`BLOCK`] (D-2233), and a reset
//!   of a close and the end of the stream come after it. A close drops what
//!   is in flight to its end as unread (D-2234), and the finish lets
//!   everything in flight arrive at once. The `delay` line numbers pieces
//!   from 1 and writes its span as `duration::show` does (D-2234).
//! - **The finish** (D-2051, D-2222) takes the network's names out after
//!   the case's timers ([`clear`]): a later connect is refused, while the
//!   handles that live on keep working, as in-memory pipes that draw no
//!   choices, since a dissolved case decides nothing. The port counter
//!   stays, so a fiber of a dissolved case that listens on port 0 never
//!   gets a port twice.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::MutexGuard;

use super::CaseRef;
use crate::ctx::ExecCtx;
use crate::fiber_ops::cancel::{self, Cancelled};
use crate::fiber_ops::needs_scheduler;
use crate::net::{
    BLOCK, CaseConnection, CaseListener, KIND_ADDRESS_IN_USE, KIND_CLOSED, KIND_CONNECTION_REFUSED,
    KIND_CONNECTION_RESET, KIND_INVALID_INPUT, NetError, Worked,
};
use crate::sched::timer::{TimerHandle, TimerTarget};
use crate::sched::{
    AfterSwitch, Unlock, WaitHeader, WaitOp, WaitState, begin_park, cancel_park, case_hooks, park,
    wake,
};

#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;

/// The first port that port 0 gives in a case (D-2225): the start of the
/// dynamic ports.
const FIRST_PORT: u32 = 49_152;

/// How many connections a listener holds unaccepted before a `connect`
/// waits (D-2219): the backlog of the operating system's path.
const BACKLOG: usize = 128;

/// The most pieces into which a write splits its data (D-2217).
const MOST_PIECES: usize = 8;

/// The delays that `with_network_faults` draws for a delivered piece, in
/// nanoseconds of the case's clock, with their spans as a world line writes
/// them, as `duration::show` does (D-2216, D-2220, D-2234): choice 0 is no
/// delay.
const DELAYS: [(i128, &str); 7] = [
    (0, "0s"),
    (1_000_000, "1ms"),
    (10_000_000, "10ms"),
    (100_000_000, "100ms"),
    (1_000_000_000, "1s"),
    (10_000_000_000, "10s"),
    (60_000_000_000, "60s"),
];

/// The pieces of `data` split into `count` even pieces, in order
/// (D-2217, D-2232): each has `data.len() / count` bytes, and the first
/// `data.len() % count` one more. `count` is from 1 to `data.len()`, so
/// no piece is empty.
fn even_pieces(data: &[u8], count: usize) -> impl Iterator<Item = &[u8]> {
    let count = count.clamp(1, data.len().max(1));
    let base = data.len().checked_div(count).unwrap_or(0);
    let longer = data.len().checked_rem(count).unwrap_or(0);
    let mut rest = data;
    (0..count).map(move |index| {
        let size = if index < longer {
            base.saturating_add(1)
        } else {
            base
        };
        let (piece, after) = rest.split_at(size.min(rest.len()));
        rest = after;
        piece
    })
}

/// A host of the simulated network (D-1842, D-2219, D-2225, D-2228): only
/// a name, never looked up. Two hosts are one host when their values are
/// equal.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Host {
    /// `0.0.0.0` or `::`: a listener on it accepts every name.
    Any,
    /// `localhost`, `127.0.0.1` and `::1`.
    Loopback,
    /// Any other IP literal, compared as an address.
    Address(IpAddr),
    /// Any other name, in ASCII lower case.
    Name(String),
}

impl Host {
    /// The host that `host`, a checked host of a `listen` or a
    /// `connect`, names (D-2228): an IP literal in its canonical form, so
    /// that an IPv4-mapped IPv6 address is its IPv4 address and
    /// `::ffff:0.0.0.0` the wildcard; any other spelling, such as
    /// `localhost.`, `127.1` or `[::1]`, a name in ASCII lower case.
    fn of(host: &str) -> Self {
        if let Ok(address) = host.parse::<IpAddr>() {
            let address = address.to_canonical();
            if address.is_unspecified() {
                Self::Any
            } else if address == IpAddr::V4(Ipv4Addr::LOCALHOST)
                || address == IpAddr::V6(Ipv6Addr::LOCALHOST)
            {
                Self::Loopback
            } else {
                Self::Address(address)
            }
        } else if host.eq_ignore_ascii_case("localhost") {
            Self::Loopback
        } else {
            Self::Name(host.to_ascii_lowercase())
        }
    }
}

/// One end of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    /// The end that `connect` gives.
    Client,
    /// The end that `accept` gives, held by the backlog until then.
    Server,
}

impl Side {
    /// The other end.
    const fn peer(self) -> Self {
        match self {
            Self::Client => Self::Server,
            Self::Server => Self::Client,
        }
    }
}

/// What one end of a connection is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent facts of an end, each set once, as a socket keeps them"
)]
struct End {
    /// A [`SimConnection`], a backlog or a waiting connect holds it.
    held: bool,
    /// `close` closed it, or its listener closed before accepting it.
    closed: bool,
    /// `shutdown_write` ended what it writes.
    shut: bool,
    /// A reset reached it: every later read and non-empty write fails so
    /// (D-2230).
    reset: bool,
}

/// One direction of a connection (D-1843, D-2223, D-2225): the bytes that
/// its writing end sent and its reading end has not read, and the fibers
/// that wait on it.
#[derive(Default)]
struct Flow {
    /// The unread bytes, in the order they were written; a write puts in at
    /// most what fits under [`BLOCK`].
    data: VecDeque<u8>,
    /// The reads that wait for the direction's read turn, first come first.
    readers: VecDeque<Arc<Waiter>>,
    /// The read that holds the read turn and waits for data or the end: at
    /// most one.
    starved: VecDeque<Arc<Waiter>>,
    /// Whether a read holds the read turn.
    reading: bool,
    /// The writes and `shutdown_write`s that wait for the direction's
    /// turn, first come first.
    writers: VecDeque<Arc<Waiter>>,
    /// The write that holds the turn and waits for room: at most one.
    room: VecDeque<Arc<Waiter>>,
    /// Whether a write or a `shutdown_write` holds the turn.
    busy: bool,
    /// The pieces in flight, in the order they were written (D-2220): a
    /// delayed piece, and every piece written behind it, which arrives with
    /// it, so that a piece never arrives before one written before it. They
    /// count as unread toward [`BLOCK`], and the end of the stream comes
    /// after them.
    in_flight: VecDeque<Delayed>,
    /// The number of the next piece put in flight.
    next_piece: u64,
}

/// A piece in flight (D-2220): its bytes, whether its delay has run out,
/// and the timer of its delay, cancelled when the piece is dropped.
#[derive(Debug)]
struct Delayed {
    /// Its number in its direction.
    number: u64,
    /// Its bytes; a piece put in while it waits for room grows.
    bytes: Vec<u8>,
    /// Its delay ran out, or it had none: it arrives once every piece
    /// before it has.
    due: bool,
    /// The timer of its delay, once armed.
    timer: Option<TimerHandle>,
}

impl Drop for Delayed {
    /// A piece dropped in flight, by a close, a reset or its arrival,
    /// cancels its timer, which then counts as pending no more; a timer that
    /// fired is not changed. The cancel takes only the timer entry's own
    /// lock, a leaf, so it may run under the network's lock.
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            let _: bool = timer.cancel();
        }
    }
}

/// Where [`Flow::put`] put the bytes of a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Put {
    /// Into the unread bytes: they arrived.
    Arrived,
    /// In flight, behind a delayed piece or into the delayed piece itself.
    Held,
    /// In flight as a new delayed piece of this number, whose timer the
    /// writer arms once the lock is released.
    Delayed(u64),
}

impl fmt::Debug for Flow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Flow")
            .field("unread", &self.data.len())
            .field("readers", &self.readers.len())
            .field("starved", &self.starved.len())
            .field("reading", &self.reading)
            .field("writers", &self.writers.len())
            .field("room", &self.room.len())
            .field("busy", &self.busy)
            .field("in_flight", &self.in_flight.len())
            .field("next_piece", &self.next_piece)
            .finish()
    }
}

impl Flow {
    /// The bytes not read yet: those that arrived and those in flight
    /// (D-2233), so a write waits for room while delayed pieces fill it.
    fn unread(&self) -> usize {
        self.in_flight.iter().fold(self.data.len(), |sum, piece| {
            sum.saturating_add(piece.bytes.len())
        })
    }

    /// Puts `bytes` of a piece (D-1843, D-2220): into the delayed piece
    /// `piece` while it is in flight; else, when `delayed`, in flight as a
    /// new delayed piece; else behind the pieces in flight, if any, to arrive
    /// with them; else into the unread bytes.
    fn put(&mut self, bytes: &[u8], piece: Option<u64>, delayed: bool) -> Put {
        if let Some(number) = piece
            && let Some(own) = self.in_flight.iter_mut().find(|own| own.number == number)
        {
            own.bytes.extend_from_slice(bytes);
            return Put::Held;
        }
        if !delayed && self.in_flight.is_empty() {
            self.data.extend(bytes);
            return Put::Arrived;
        }
        let number = self.next_piece;
        self.next_piece = self.next_piece.wrapping_add(1);
        self.in_flight.push_back(Delayed {
            number,
            bytes: bytes.to_vec(),
            due: !delayed,
            timer: None,
        });
        if delayed {
            Put::Delayed(number)
        } else {
            Put::Held
        }
    }

    /// The delay of the piece `number` ran out (D-2220): it arrives, with
    /// the pieces behind it that are due, once every piece before it has.
    /// Whether bytes arrived; nothing when the piece is no longer in flight.
    fn arrive(&mut self, number: u64) -> bool {
        let Some(piece) = self
            .in_flight
            .iter_mut()
            .find(|piece| piece.number == number)
        else {
            return false;
        };
        piece.due = true;
        self.land()
    }

    /// Every piece in flight arrives now, in order: the finish's, after which
    /// no timer of the case fires (D-2051, D-2222). Whether bytes arrived.
    fn flush(&mut self) -> bool {
        for piece in &mut self.in_flight {
            piece.due = true;
        }
        self.land()
    }

    /// Moves the pieces at the front of the flight that are due into the
    /// unread bytes. Whether any moved.
    fn land(&mut self) -> bool {
        let mut landed = false;
        while self.in_flight.front().is_some_and(|piece| piece.due) {
            if let Some(piece) = self.in_flight.pop_front() {
                self.data.extend(&piece.bytes);
                landed = true;
            }
        }
        landed
    }

    /// Drops the bytes not read yet, those in flight too, whose timers are
    /// cancelled. Whether there were any.
    fn drop_unread(&mut self) -> bool {
        let unread = !self.data.is_empty() || !self.in_flight.is_empty();
        self.data.clear();
        self.in_flight.clear();
        unread
    }

    /// The FIFO `line`.
    const fn line(&mut self, line: Line) -> &mut VecDeque<Arc<Waiter>> {
        match line {
            Line::Readers => &mut self.readers,
            Line::Starved => &mut self.starved,
            Line::Writers => &mut self.writers,
            Line::Room => &mut self.room,
        }
    }

    /// Settles the first waiter of `line` that a cancellation has not won,
    /// as served, and adds it to `woken`.
    fn serve_first(&mut self, line: Line, woken: &mut Vec<Arc<Waiter>>) {
        if let Some(waiter) = first_settled(self.line(line), WaitState::Claimed, |_| {}) {
            woken.push(waiter);
        }
    }

    /// Settles every waiter of `line` as closed, to look again at what
    /// changed, and adds them to `woken`.
    fn wake_line(&mut self, line: Line, woken: &mut Vec<Arc<Waiter>>) {
        let waiters = self.line(line);
        while let Some(waiter) = first_settled(waiters, WaitState::Closed, |_| {}) {
            woken.push(waiter);
        }
    }

    /// [`Flow::wake_line`] for every FIFO but the reads that wait for the
    /// read turn: the turn reaches them one at a time, in their order, from
    /// the read that holds it, which this wakes.
    fn wake_every(&mut self, woken: &mut Vec<Arc<Waiter>>) {
        for line in [Line::Starved, Line::Writers, Line::Room] {
            self.wake_line(line, woken);
        }
    }

    /// Gives up the turn of the direction: to the first waiting writer, which
    /// is then woken and holds it, else to nobody.
    fn pass_turn(&mut self, woken: &mut Vec<Arc<Waiter>>) {
        match first_settled(&mut self.writers, WaitState::Claimed, |_| {}) {
            Some(next) => woken.push(next),
            None => self.busy = false,
        }
    }

    /// Gives up the read turn of the direction: to the first waiting read,
    /// which is then woken and holds it, else to nobody.
    fn pass_read_turn(&mut self, woken: &mut Vec<Arc<Waiter>>) {
        match first_settled(&mut self.readers, WaitState::Claimed, |_| {}) {
            Some(next) => woken.push(next),
            None => self.reading = false,
        }
    }
}

/// A connection: its two ends and the two directions between them, one
/// entry that both ends share (D-2222).
///
/// D-2236: its alignment of 16 keeps the code of the case's
/// `BTreeMap<u64, Pair>` apart from that of a map every program links.
/// The build test of D-2092 reads symbol names, and LLVM merges identical
/// functions when it compiles the runtime: with an 8-byte `Pair`, a node
/// function of `BTreeMap<u64, Pair>` was merged with that of
/// `BTreeMap<u64, u64>`, kept the case's name, and showed in executables
/// that run no property. The pair is larger now, but the alignment stays,
/// so that the test keeps telling case code apart from common code
/// whatever the pair holds.
#[derive(Debug)]
#[repr(align(16))]
struct Pair {
    /// The end that `connect` gave.
    client: End,
    /// The end that `accept` gives.
    server: End,
    /// What the client writes and the server reads.
    up: Flow,
    /// What the server writes and the client reads.
    down: Flow,
}

impl Pair {
    /// A connection whose two ends are held and open.
    fn new() -> Self {
        let open = End {
            held: true,
            ..End::default()
        };
        Self {
            client: open,
            server: open,
            up: Flow::default(),
            down: Flow::default(),
        }
    }

    /// The direction that `side` reads.
    const fn read_by(&mut self, side: Side) -> &mut Flow {
        match side {
            Side::Client => &mut self.down,
            Side::Server => &mut self.up,
        }
    }

    /// Closes the end `side` (D-1186, D-2219, D-2225): what it has not
    /// read goes, and if there was some, the peer is reset, though it first
    /// reads what had arrived for it and what is in flight to it (D-2234);
    /// every waiter of the connection looks again, the reads that wait for
    /// a read turn once the turn reaches them.
    fn close_end(&mut self, side: Side, woken: &mut Vec<Arc<Waiter>>) {
        self.end_mut(side).closed = true;
        // What is in flight to it counts as unread (D-2220, D-2234).
        let unread = self.read_by(side).drop_unread();
        if unread {
            self.end_mut(side.peer()).reset = true;
        }
        self.up.wake_every(woken);
        self.down.wake_every(woken);
    }

    /// The harsh reset that `with_network_faults` draws (D-2220): both ends
    /// are reset, the bytes in flight and unread in both directions are
    /// dropped, and every waiter of the connection looks again, so that every
    /// later read or non-empty write on either end fails with the reset,
    /// while a `close` still succeeds (D-2230).
    fn reset_both(&mut self, woken: &mut Vec<Arc<Waiter>>) {
        self.client.reset = true;
        self.server.reset = true;
        let _: bool = self.up.drop_unread();
        let _: bool = self.down.drop_unread();
        self.up.wake_every(woken);
        self.down.wake_every(woken);
    }

    /// The end `side`.
    const fn end(&self, side: Side) -> &End {
        match side {
            Side::Client => &self.client,
            Side::Server => &self.server,
        }
    }

    /// The end `side`, to change.
    const fn end_mut(&mut self, side: Side) -> &mut End {
        match side {
            Side::Client => &mut self.client,
            Side::Server => &mut self.server,
        }
    }

    /// Whether neither end is held any more, so the entry can go.
    const fn unheld(&self) -> bool {
        !self.client.held && !self.server.held
    }
}

/// A fiber that waits in a FIFO of the network (D-2223): a listener's
/// accepts or connects, or a direction's reads, writes, the read that
/// waits for data or the write that waits for room. It holds the header
/// that its server, a close or a change settles, and the connection that
/// its server gave an accept or a connect.
#[derive(Debug)]
struct Waiter {
    /// What the server, the close or the cancellation walk settles.
    header: WaitHeader,
    /// The number of the connection given to a waiter that was served,
    /// written before its header is settled; 0 until then.
    pair: AtomicU64,
}

impl Waiter {
    /// A waiter for `me`, the running fiber.
    fn new(me: &ExecCtx) -> Self {
        Self {
            header: WaitHeader::new(me),
            pair: AtomicU64::new(0),
        }
    }
}

/// Which FIFO of a listener a fiber waits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Queue {
    /// `accept` on an empty backlog.
    Accepts,
    /// `connect` on a full backlog.
    Connects,
}

/// A listener of a case's network.
#[derive(Debug)]
struct Listening {
    /// The host and port it listens on.
    key: (Host, u16),
    /// Until `close_listener` or the finalizer closes it.
    open: bool,
    /// The connections it has not accepted, first come first, by number;
    /// each holds its server end.
    backlog: VecDeque<u64>,
    /// The accepts that wait for a connection, first come first.
    accepts: VecDeque<Arc<Waiter>>,
    /// The connects that wait for room in the backlog, first come first.
    connects: VecDeque<Arc<Waiter>>,
}

impl Listening {
    /// The FIFO `queue`.
    fn queue(&mut self, queue: Queue) -> &mut VecDeque<Arc<Waiter>> {
        match queue {
            Queue::Accepts => &mut self.accepts,
            Queue::Connects => &mut self.connects,
        }
    }
}

/// Takes the first waiter of `queue` whose header this settles as `to`,
/// after `before` ran on it; a waiter that a cancellation won first is
/// dropped from the FIFO and skipped (D-1000).
fn first_settled(
    queue: &mut VecDeque<Arc<Waiter>>,
    to: WaitState,
    before: impl Fn(&Waiter),
) -> Option<Arc<Waiter>> {
    while let Some(waiter) = queue.pop_front() {
        before(&waiter);
        if waiter.header.try_settle_arm(to, 0) {
            return Some(waiter);
        }
    }
    None
}

/// A FIFO of one direction of a connection (D-2223).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// Reads that wait for the direction's read turn.
    Readers,
    /// The read that holds the read turn and waits for data or the end.
    Starved,
    /// Writes and `shutdown_write`s that wait for the direction's turn.
    Writers,
    /// The write that holds the turn and waits for room.
    Room,
}

/// Where a fiber waits (D-2223).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    /// A FIFO of the listener of this number.
    Listener(u64, Queue),
    /// A FIFO of the direction of the connection of this number that the
    /// end `Side` reads.
    Flow(u64, Side, Line),
}

/// What a waiter found when it was woken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waited {
    /// Its server served it: gave an accept or a connect the connection of
    /// this number, or a write or a read the direction's turn (0); a read
    /// that holds the turn looks again.
    Served(u64),
    /// Its listener closed, or something changed that it looks at again.
    Closed,
}

/// A case's simulated network (D-1842, D-2222), under its lock.
#[derive(Debug)]
pub(super) struct CaseNet {
    /// The open listeners by host and port, each by its number.
    bound: BTreeMap<(Host, u16), u64>,
    /// Every listener that a handle holds, by number.
    listeners: BTreeMap<u64, Listening>,
    /// Every connection that an end of which is held, by number.
    pairs: BTreeMap<u64, Pair>,
    /// The port that port 0 gives next; past 65535 none is left.
    next_port: u32,
    /// The number of the next listener or connection.
    next_id: u64,
    /// Set by the finish ([`clear`]): no piece is put in flight after it,
    /// since no timer of the case fires any more (D-2051, D-2222).
    cleared: bool,
}

impl Default for CaseNet {
    fn default() -> Self {
        Self {
            bound: BTreeMap::new(),
            listeners: BTreeMap::new(),
            pairs: BTreeMap::new(),
            next_port: FIRST_PORT,
            next_id: 1,
            cleared: false,
        }
    }
}

impl CaseNet {
    /// A fresh number for a listener or a connection.
    fn fresh(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    /// Whether a listener holds `port` on any host.
    fn port_held(&self, port: u16) -> bool {
        self.bound.keys().any(|&(_, held)| held == port)
    }

    /// The port a `listen` on `port` takes: `port` itself, or for 0 the
    /// counter's next one that no listener holds (D-2225).
    ///
    /// # Errors
    ///
    /// Kind 10 when the counter is past 65535.
    fn take_port(&mut self, port: u16) -> Result<u16, NetError> {
        if port != 0 {
            return Ok(port);
        }
        loop {
            let taken =
                u16::try_from(self.next_port).map_err(|_| NetError::fixed(KIND_ADDRESS_IN_USE))?;
            self.next_port = self.next_port.saturating_add(1);
            if !self.port_held(taken) {
                return Ok(taken);
            }
        }
    }

    /// Whether a listener on `host` and `port` is address in use
    /// (D-2219): another one on the same host and port, or a wildcard and
    /// any other one on the port.
    fn in_use(&self, host: &Host, port: u16) -> bool {
        if *host == Host::Any {
            return self.port_held(port);
        }
        self.bound.contains_key(&(host.clone(), port))
            || self.bound.contains_key(&(Host::Any, port))
    }

    /// A new open listener on `host` and `port`, 0 for the counter's next
    /// port: its number and its port.
    ///
    /// # Errors
    ///
    /// Kind 10 when the counter is past 65535 or the host and port are in
    /// use.
    fn bind(&mut self, host: Host, port: u16) -> Result<(u64, u16), NetError> {
        let port = self.take_port(port)?;
        if self.in_use(&host, port) {
            return Err(NetError::fixed(KIND_ADDRESS_IN_USE));
        }
        let id = self.fresh();
        self.bound.insert((host.clone(), port), id);
        self.listeners.insert(
            id,
            Listening {
                key: (host, port),
                open: true,
                backlog: VecDeque::new(),
                accepts: VecDeque::new(),
                connects: VecDeque::new(),
            },
        );
        Ok((id, port))
    }

    /// The open listener that a `connect` to `host` and `port` reaches:
    /// the one on that host, else a wildcard on the port (D-1842).
    fn find(&self, host: &Host, port: u16) -> Option<u64> {
        self.bound
            .get(&(host.clone(), port))
            .or_else(|| self.bound.get(&(Host::Any, port)))
            .copied()
    }

    /// A new connection whose two ends are held.
    fn new_pair(&mut self, id: u64) {
        self.pairs.insert(id, Pair::new());
    }

    /// A connect's arrival at the open listener `listener`: the number of
    /// its connection, handed to the first waiting accept, which is then
    /// returned to be woken, or put into the backlog. `None`, with nothing
    /// changed, when the backlog is full.
    fn arrive(&mut self, listener: u64) -> Option<(u64, Option<Arc<Waiter>>)> {
        let id = self.next_id;
        let listening = self.listeners.get_mut(&listener)?;
        let taker = first_settled(&mut listening.accepts, WaitState::Claimed, |waiter| {
            waiter.pair.store(id, Ordering::Release);
        });
        if taker.is_none() {
            if listening.backlog.len() >= BACKLOG {
                return None;
            }
            listening.backlog.push_back(id);
        }
        let fresh = self.fresh();
        self.new_pair(fresh);
        Some((fresh, taker))
    }

    /// An accept's take from the backlog of `listener`: the number of the
    /// first connection, if any, and the first waiting connect, whose
    /// connection this completes into the backlog in its place, to be
    /// woken.
    fn take(&mut self, listener: u64) -> Option<(u64, Option<Arc<Waiter>>)> {
        let id = self.next_id;
        let listening = self.listeners.get_mut(&listener)?;
        let taken = listening.backlog.pop_front()?;
        let refill = first_settled(&mut listening.connects, WaitState::Claimed, |waiter| {
            waiter.pair.store(id, Ordering::Release);
        });
        if refill.is_some() {
            listening.backlog.push_back(id);
            let fresh = self.fresh();
            self.new_pair(fresh);
        }
        Some((taken, refill))
    }

    /// Closes the listener `listener` (D-1186, D-2225): its name goes, the
    /// connections it never accepted are reset, and its waiters are
    /// settled as closed; returns them, to be woken.
    ///
    /// # Errors
    ///
    /// Kind 12 when it was closed already.
    fn close_listener(&mut self, listener: u64) -> Result<Vec<Arc<Waiter>>, NetError> {
        let Some(listening) = self.listeners.get_mut(&listener) else {
            return Err(NetError::fixed(KIND_CLOSED));
        };
        if !listening.open {
            return Err(NetError::fixed(KIND_CLOSED));
        }
        listening.open = false;
        let key = listening.key.clone();
        let backlog = std::mem::take(&mut listening.backlog);
        let mut woken = Vec::new();
        for queue in [Queue::Accepts, Queue::Connects] {
            let waiters = listening.queue(queue);
            while let Some(waiter) = first_settled(waiters, WaitState::Closed, |_| {}) {
                woken.push(waiter);
            }
        }
        if self.bound.get(&key) == Some(&listener) {
            self.bound.remove(&key);
        }
        for id in backlog {
            if let Some(pair) = self.pairs.get_mut(&id) {
                *pair.end_mut(Side::Server) = End {
                    held: false,
                    closed: true,
                    ..End::default()
                };
                pair.end_mut(Side::Client).reset = true;
                let _: bool = pair.up.drop_unread();
                pair.up.wake_every(&mut woken);
                pair.down.wake_every(&mut woken);
                if pair.unheld() {
                    self.pairs.remove(&id);
                }
            }
        }
        Ok(woken)
    }

    /// The FIFO at `spot`, if its listener or connection is still there.
    fn fifo(&mut self, spot: Spot) -> Option<&mut VecDeque<Arc<Waiter>>> {
        match spot {
            Spot::Listener(listener, queue) => self
                .listeners
                .get_mut(&listener)
                .map(|listening| listening.queue(queue)),
            Spot::Flow(pair, side, line) => self
                .pairs
                .get_mut(&pair)
                .map(|pair| pair.read_by(side).line(line)),
        }
    }

    /// Takes `waiter` out of the FIFO at `spot`, if it is still there.
    fn unqueue(&mut self, spot: Spot, waiter: &Arc<Waiter>) {
        if let Some(fifo) = self.fifo(spot) {
            fifo.retain(|queued| !Arc::ptr_eq(queued, waiter));
        }
    }
}

/// Wakes the waiters an operation settled, once its lock is released.
fn wake_all(woken: Vec<Arc<Waiter>>) {
    for waiter in woken {
        // SAFETY: the settle won the header, so its fiber is parked or
        // parking with the network's lock, released before it can run,
        // and nothing else wakes it: it cannot retire before this wake.
        unsafe { wake(waiter.header.fiber(), false) };
    }
}

/// Parks `me`, the running fiber, in the FIFO at `spot`, which `net`,
/// the lock of `case`'s network, holds, with the wait site `op`
/// (D-2223), until a server, a close or a change that it looks at again
/// settles its header, or a cancellation wins it. The lock is released by
/// the park. A FIFO that is gone is a change: `me` does not park.
///
/// # Errors
///
/// [`Cancelled`] when a cancellation reached `me` before or while it
/// waited: it has left the FIFO and taken nothing (D-1000).
fn wait(
    me: &ExecCtx,
    case: &CaseRef,
    mut net: MutexGuard<'_, CaseNet>,
    spot: Spot,
    op: WaitOp,
) -> Result<Waited, Cancelled> {
    if me.sched.runtime().is_none() {
        // Only a fiber of a runtime parks; a case on the thread backend
        // never reaches its network (D-2215).
        drop(net);
        needs_scheduler(op.name());
    }
    if net.fifo(spot).is_none() {
        return Ok(Waited::Closed);
    }
    let waiter = Arc::new(Waiter::new(me));
    me.sched.note_wait(op, me.wait_frame());
    begin_park(me);
    if let Some(fifo) = net.fifo(spot) {
        fifo.push_back(Arc::clone(&waiter));
    }
    // SAFETY: `waiter` is held by this frame until after `unpublish`
    // below.
    if unsafe { cancel::publish(me, &waiter.header) }.is_err() {
        // Cancelled before it waits: no server has seen the waiter, which
        // this lock still hides.
        net.unqueue(spot, &waiter);
        drop(net);
        cancel_park(me);
        me.sched.clear_wait();
        return Err(Cancelled);
    }
    park(me, AfterSwitch::Park(Some(Unlock::new(net))));
    me.sched.clear_wait();
    cancel::unpublish(me);
    match waiter.header.state() {
        WaitState::Claimed => Ok(Waited::Served(waiter.pair.load(Ordering::Acquire))),
        WaitState::Closed => Ok(Waited::Closed),
        // The walk won the header; the server may not have popped it yet.
        // A fiber is woken only by the one that settled its header, so
        // `Waiting` is never seen here.
        WaitState::Cancelled | WaitState::Waiting => {
            case.net.lock().unqueue(spot, &waiter);
            Err(Cancelled)
        }
    }
}

/// The host and port of a `listen` or `connect`, checked as the operating
/// system's path checks them (`net.md` §Addresses): kind 13 for a port
/// outside 0 to 65535 or a host that is empty or holds U+0000.
fn checked(host: &str, port: i64) -> Result<u16, NetError> {
    let invalid = || NetError::fixed(KIND_INVALID_INPUT);
    let port = u16::try_from(port).map_err(|_| invalid())?;
    if host.is_empty() || host.contains('\0') {
        return Err(invalid());
    }
    Ok(port)
}

/// The table's `net_listen` (D-2222): a listener of `case`'s network on
/// `host` and `port`, for `me`, a fiber of the case.
pub(super) fn listen(
    _me: &ExecCtx,
    case: &CaseRef,
    host: &str,
    port: i64,
) -> Result<Box<dyn CaseListener>, NetError> {
    let port = checked(host, port)?;
    let (id, port) = case.net.lock().bind(Host::of(host), port)?;
    Ok(Box::new(SimListener {
        case: case.clone(),
        id,
        port,
    }))
}

/// The table's `net_connect` (D-2222): a connection of `case`'s network to
/// `host` and `port`, for `me`, a fiber of the case, which waits while
/// the listener's backlog is full (D-2219). With no open listener there, it
/// is refused (D-1842), and so is one whose listener closes while it waits
/// (D-2225).
pub(super) fn connect(
    me: &ExecCtx,
    case: &CaseRef,
    host: &str,
    port: i64,
) -> Worked<Box<dyn CaseConnection>> {
    let port = match checked(host, port) {
        Ok(port) => port,
        Err(error) => return Ok(Err(error)),
    };
    let host = Host::of(host);
    let mut net = case.net.lock();
    let Some(mut listener) = net.find(&host, port) else {
        return Ok(Err(NetError::fixed(KIND_CONNECTION_REFUSED)));
    };
    if case.faults {
        // D-2220: a refusal is a choice at a connect that finds a listener,
        // drawn with the network's lock released (D-2222).
        drop(net);
        let refused = case.fault_choice(me, 2, "net::connect", |_, op, place| {
            format!("  refused at {place} in {op}\n")
        });
        if refused != 0 {
            return Ok(Err(NetError::fixed(KIND_CONNECTION_REFUSED)));
        }
        net = case.net.lock();
        let Some(found) = net.find(&host, port) else {
            return Ok(Err(NetError::fixed(KIND_CONNECTION_REFUSED)));
        };
        listener = found;
    }
    let pair = match net.arrive(listener) {
        Some((pair, taker)) => {
            drop(net);
            wake_all(taker.into_iter().collect());
            pair
        }
        None => match wait(
            me,
            case,
            net,
            Spot::Listener(listener, Queue::Connects),
            WaitOp::Connect,
        )? {
            Waited::Served(pair) => pair,
            Waited::Closed => return Ok(Err(NetError::fixed(KIND_CONNECTION_REFUSED))),
        },
    };
    Ok(Ok(Box::new(SimConnection {
        case: case.clone(),
        pair,
        side: Side::Client,
    })))
}

/// The finish's step for the network (D-2051, D-2222): the names of its
/// listeners are taken out under its lock and dropped after it is
/// released, so a later connect is refused. The listeners and connections
/// that handles hold keep working, and the port counter stays, since it
/// never gives a port twice, also to a fiber of the dissolved case
/// (D-2225).
pub(super) fn clear(case: &CaseRef) {
    let mut woken = Vec::new();
    let bound = {
        let mut net = case.net.lock();
        net.cleared = true;
        // The timers of the delays were cleared before: what is in flight
        // arrives now, so that no read of a dissolved case waits for ever
        // (D-2220).
        for pair in net.pairs.values_mut() {
            for flow in [&mut pair.up, &mut pair.down] {
                if flow.flush() {
                    flow.serve_first(Line::Starved, &mut woken);
                }
            }
        }
        std::mem::take(&mut net.bound)
    };
    drop(bound);
    wake_all(woken);
}

/// The timer of a delayed piece (D-2220): when the case's clock reaches the
/// end of its delay, the piece arrives, with the pieces behind it that are
/// due, once every piece before it has, and the read that waits for data is
/// served, woken after the network's lock is released. It runs with no lock
/// held, as every target of a case's timer does (`Firing::fire`),
/// and holds the case weakly, so a timer left in the heap keeps no case. A
/// piece that a close or a reset dropped meanwhile is gone, and its timer
/// moves nothing. Its site's operation is `net::write_bytes`, so under
/// `with_timer_races` it fires early with the line `timer of
/// net::write_bytes fired early at <place>` (D-2216).
struct DelayTimer {
    /// The case whose network it is of.
    case: case_hooks::WeakCase,
    /// The number of the connection's entry.
    pair: u64,
    /// The end that reads the piece.
    reader: Side,
    /// The piece's number in its direction.
    piece: u64,
}

impl TimerTarget for DelayTimer {
    fn fire(&self) {
        let Some(case) = self.case.upgrade() else {
            return;
        };
        let mut woken = Vec::new();
        {
            let mut net = case.net.lock();
            if let Some(pair) = net.pairs.get_mut(&self.pair) {
                let flow = pair.read_by(self.reader);
                if flow.arrive(self.piece) {
                    flow.serve_first(Line::Starved, &mut woken);
                }
            }
        }
        wake_all(woken);
    }
}

/// A listener of a case's network: the case and the number of its entry.
struct SimListener {
    /// The case whose network it is of.
    case: CaseRef,
    /// The number of its entry in [`CaseNet::listeners`].
    id: u64,
    /// The port it listens on, also after a close (D-1186).
    port: u16,
}

impl fmt::Debug for SimListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimListener")
            .field("id", &self.id)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl CaseListener for SimListener {
    fn port(&self) -> u16 {
        self.port
    }

    fn accept(&self, me: &ExecCtx) -> Worked<Box<dyn CaseConnection>> {
        let mut net = self.case.net.lock();
        if !net
            .listeners
            .get(&self.id)
            .is_some_and(|listening| listening.open)
        {
            return Ok(Err(NetError::fixed(KIND_CLOSED)));
        }
        let pair = match net.take(self.id) {
            Some((pair, refill)) => {
                drop(net);
                wake_all(refill.into_iter().collect());
                pair
            }
            None => match wait(
                me,
                &self.case,
                net,
                Spot::Listener(self.id, Queue::Accepts),
                WaitOp::Accept,
            )? {
                Waited::Served(pair) => pair,
                Waited::Closed => return Ok(Err(NetError::fixed(KIND_CLOSED))),
            },
        };
        Ok(Ok(Box::new(SimConnection {
            case: self.case.clone(),
            pair,
            side: Side::Server,
        })))
    }

    fn close(&self) -> Result<(), NetError> {
        let woken = self.case.net.lock().close_listener(self.id)?;
        wake_all(woken);
        Ok(())
    }
}

impl Drop for SimListener {
    /// The finalizer's close (D-2225), then the entry goes.
    fn drop(&mut self) {
        let woken = {
            let mut net = self.case.net.lock();
            let woken = net.close_listener(self.id).unwrap_or_default();
            net.listeners.remove(&self.id);
            woken
        };
        wake_all(woken);
    }
}

/// One end of a connection of a case's network: the case, the number of
/// the connection's entry and which end.
struct SimConnection {
    /// The case whose network it is of.
    case: CaseRef,
    /// The number of its entry in [`CaseNet::pairs`].
    pair: u64,
    /// Which end it is.
    side: Side,
}

impl fmt::Debug for SimConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimConnection")
            .field("pair", &self.pair)
            .field("side", &self.side)
            .finish_non_exhaustive()
    }
}

impl SimConnection {
    /// This end and the peer's, read under the network's lock; `None` for
    /// an entry that is gone, which a held end never sees.
    fn ends(&self, net: &CaseNet) -> Option<(End, End)> {
        let pair = net.pairs.get(&self.pair)?;
        Some((*pair.end(self.side), *pair.end(self.side.peer())))
    }

    /// The failure that a closed or reset end gives before anything else.
    fn failed(mine: End) -> Option<NetError> {
        if mine.closed {
            Some(NetError::fixed(KIND_CLOSED))
        } else if mine.reset {
            Some(NetError::fixed(KIND_CONNECTION_RESET))
        } else {
            None
        }
    }

    /// Why a write on this end fails now (D-2225): a closed end is kind 12;
    /// a reset end, one whose own `shutdown_write` ran and one whose peer
    /// closed are kind 9, as the operating system's `EPIPE` and
    /// `ECONNRESET` are.
    fn write_failure(&self, net: &CaseNet) -> Option<NetError> {
        let Some((mine, peer)) = self.ends(net) else {
            return Some(NetError::fixed(KIND_CLOSED));
        };
        Self::failed(mine)
            .or_else(|| (mine.shut || peer.closed).then(|| NetError::fixed(KIND_CONNECTION_RESET)))
    }

    /// The direction this end writes, which its peer reads.
    fn outgoing<'a>(&self, net: &'a mut CaseNet) -> Option<&'a mut Flow> {
        net.pairs
            .get_mut(&self.pair)
            .map(|pair| pair.read_by(self.side.peer()))
    }

    /// Takes the turn of the direction this end writes, for a write (`op`
    /// `net::write_bytes`) or a `shutdown_write`, in the order they came
    /// (D-1001, D-1185): at once when nobody holds it or waits for it, else
    /// after waiting in its FIFO of writers. `fails` says why the
    /// operation cannot go on, which ends the wait. Returns the lock, held,
    /// with the turn, or the failure, with no turn.
    fn take_turn<'a>(
        &'a self,
        me: &ExecCtx,
        mut net: MutexGuard<'a, CaseNet>,
        op: WaitOp,
        fails: impl Fn(&CaseNet) -> Option<NetError>,
    ) -> Worked<MutexGuard<'a, CaseNet>> {
        loop {
            if let Some(error) = fails(&net) {
                return Ok(Err(error));
            }
            let Some(flow) = self.outgoing(&mut net) else {
                return Ok(Err(NetError::fixed(KIND_CLOSED)));
            };
            if !flow.busy && flow.writers.is_empty() {
                flow.busy = true;
                return Ok(Ok(net));
            }
            let spot = Spot::Flow(self.pair, self.side.peer(), Line::Writers);
            let waited = wait(me, &self.case, net, spot, op)?;
            net = self.case.net.lock();
            if let Waited::Served(_) = waited {
                // The writer before handed the turn over.
                return Ok(Ok(net));
            }
        }
    }

    /// Takes the read turn of the direction this end reads, in the order the
    /// reads came (D-1001, D-2223): at once when nobody holds it or waits
    /// for it, else after waiting, with the wait site `net::read_bytes`, in
    /// its FIFO of readers. A closed end fails at once, with no turn.
    /// Returns the lock, held, with the turn, or the failure, with no turn.
    fn take_read_turn<'a>(
        &'a self,
        me: &ExecCtx,
        mut net: MutexGuard<'a, CaseNet>,
    ) -> Worked<MutexGuard<'a, CaseNet>> {
        loop {
            let Some(pair) = net.pairs.get_mut(&self.pair) else {
                return Ok(Err(NetError::fixed(KIND_CLOSED)));
            };
            if pair.end(self.side).closed {
                return Ok(Err(NetError::fixed(KIND_CLOSED)));
            }
            let flow = pair.read_by(self.side);
            if !flow.reading && flow.readers.is_empty() {
                flow.reading = true;
                return Ok(Ok(net));
            }
            let spot = Spot::Flow(self.pair, self.side, Line::Readers);
            let waited = wait(me, &self.case, net, spot, WaitOp::ReadBytes)?;
            net = self.case.net.lock();
            if let Waited::Served(_) = waited {
                // The read before handed the turn over.
                return Ok(Ok(net));
            }
        }
    }

    /// What a read that holds the read turn answers now, with at most `most`
    /// bytes, and the waiters its take settled; `None` when it must wait
    /// for data or the end.
    fn read_now(&self, net: &mut CaseNet, most: usize) -> Option<ReadAnswer> {
        let Some(pair) = net.pairs.get_mut(&self.pair) else {
            return Some((Err(NetError::fixed(KIND_CLOSED)), Vec::new()));
        };
        let (mine, peer) = (*pair.end(self.side), *pair.end(self.side.peer()));
        if mine.closed {
            return Some((Err(NetError::fixed(KIND_CLOSED)), Vec::new()));
        }
        let flow = pair.read_by(self.side);
        if !flow.data.is_empty() {
            let count = flow.data.len().min(most);
            let taken: Vec<u8> = flow.data.drain(..count).collect();
            let mut woken = Vec::new();
            // Room for the write that waits for it.
            flow.serve_first(Line::Room, &mut woken);
            return Some((Ok(Some(taken)), woken));
        }
        if !flow.in_flight.is_empty() {
            // Pieces in flight come before a reset and the end (D-2220).
            return None;
        }
        if mine.reset {
            // After the data that had arrived (D-2219).
            return Some((Err(NetError::fixed(KIND_CONNECTION_RESET)), Vec::new()));
        }
        if peer.shut || peer.closed {
            return Some((Ok(None), Vec::new()));
        }
        None
    }

    /// How many bytes a read that holds the read turn takes now, at most
    /// `most` (D-1843, D-2224): with `n = min(unread, most)` candidates,
    /// two or more, choice `c` that is not 0 gives `n - c`, drawn with
    /// `net` released and taken again, and writes the `short read` line
    /// (D-2216); otherwise `most`, all the read may take when it takes. The
    /// read holds the turn, so no other read takes from the direction
    /// meanwhile; a close may drop the bytes, and a write of a fiber that
    /// runs in parallel, in a dissolved case or outside the case, may add
    /// some. The take is clamped to what is there.
    fn drawn_size<'a>(
        &'a self,
        me: &ExecCtx,
        mut net: MutexGuard<'a, CaseNet>,
        most: usize,
    ) -> (MutexGuard<'a, CaseNet>, usize) {
        let candidates = net
            .pairs
            .get_mut(&self.pair)
            .map_or(0, |pair| pair.read_by(self.side).data.len())
            .min(most);
        if candidates < 2 {
            return (net, most);
        }
        drop(net);
        let choice =
            self.case
                .network_choice(me, candidates, "net::read_bytes", |choice, op, place| {
                    let count = candidates.saturating_sub(choice);
                    format!("  short read at {place} in {op}: {count} of {candidates} bytes\n")
                });
        let count = if choice == 0 {
            most
        } else {
            candidates.saturating_sub(choice)
        };
        (self.case.net.lock(), count)
    }

    /// Into how many pieces a write of `length` bytes, which holds the turn,
    /// splits its data (D-1843, D-2217, D-2224): with
    /// `min(length, 8)` candidates, two or more, choice `c` gives `c + 1`
    /// pieces, drawn with `net` released and taken again, and a choice not 0
    /// writes the `pieces` line (D-2216); otherwise one piece.
    fn drawn_pieces<'a>(
        &'a self,
        me: &ExecCtx,
        net: MutexGuard<'a, CaseNet>,
        length: usize,
    ) -> (MutexGuard<'a, CaseNet>, usize) {
        let candidates = length.min(MOST_PIECES);
        if candidates < 2 {
            return (net, 1);
        }
        drop(net);
        let choice =
            self.case
                .network_choice(me, candidates, "net::write_bytes", |choice, op, place| {
                    let pieces = choice.saturating_add(1);
                    format!("  pieces at {place} in {op}: {length} bytes in {pieces} pieces\n")
                });
        (self.case.net.lock(), choice.saturating_add(1))
    }

    /// Delivers `piece`, one piece of a write that holds the turn
    /// (D-1843, D-2217): puts in what fits under [`BLOCK`] unread, serves
    /// the read that waits for data, and waits, with the wait site
    /// `net::write_bytes`, for a read to make room for the rest. With a
    /// `delay` of the case's clock (D-2220), the piece goes in flight
    /// instead, and its timer is armed once the lock is released (D-2222);
    /// a piece behind pieces in flight goes in flight behind them, so the
    /// order is kept. Returns the lock, held, with the turn and the reads to
    /// wake, which the caller wakes once the lock is released; or the
    /// failure that `fails` gives, or a cancellation while it waited for
    /// room, with the turn given up (a prefix may have been sent, D-1000).
    fn deliver<'a>(
        &'a self,
        me: &ExecCtx,
        mut net: MutexGuard<'a, CaseNet>,
        piece: &[u8],
        delay: i128,
        mut woken: Vec<Arc<Waiter>>,
        fails: &impl Fn(&CaseNet) -> Option<NetError>,
    ) -> Worked<(MutexGuard<'a, CaseNet>, Vec<Arc<Waiter>>)> {
        let mut rest = piece;
        // The number of the piece in flight once its first bytes are.
        let mut flying = None;
        loop {
            if let Some(error) = fails(&net) {
                self.give_turn(net, woken);
                return Ok(Err(error));
            }
            let delayed = delay > 0 && flying.is_none() && !net.cleared;
            let Some(flow) = self.outgoing(&mut net) else {
                drop(net);
                wake_all(woken);
                return Ok(Err(NetError::fixed(KIND_CLOSED)));
            };
            let put = BLOCK.saturating_sub(flow.unread()).min(rest.len());
            let (now, later) = rest.split_at(put);
            let mut arm = None;
            if put > 0 {
                rest = later;
                match flow.put(now, flying, delayed) {
                    Put::Arrived => flow.serve_first(Line::Starved, &mut woken),
                    Put::Held => {}
                    Put::Delayed(number) => {
                        flying = Some(number);
                        arm = Some(number);
                    }
                }
            }
            if let Some(number) = arm {
                drop(net);
                wake_all(std::mem::take(&mut woken));
                self.arm_delay(number, delay);
                net = self.case.net.lock();
                if rest.is_empty() {
                    return Ok(Ok((net, woken)));
                }
                continue;
            }
            if rest.is_empty() {
                return Ok(Ok((net, woken)));
            }
            if !woken.is_empty() {
                // Wake the reader first, with no lock held, then look again.
                drop(net);
                wake_all(std::mem::take(&mut woken));
                net = self.case.net.lock();
                continue;
            }
            let spot = Spot::Flow(self.pair, self.side.peer(), Line::Room);
            let waited = wait(me, &self.case, net, spot, WaitOp::WriteBytes);
            net = self.case.net.lock();
            if waited.is_err() {
                // A prefix may have been sent (D-1000).
                self.give_turn(net, Vec::new());
                return Err(Cancelled);
            }
        }
    }

    /// Arms the timer of the delayed piece `number` of the direction this
    /// end writes, to end after `delay` of the case's clock (D-2220), with no
    /// lock of the network held (D-2222), and keeps its handle with the
    /// piece, so that a close or a reset that drops the piece cancels it. A
    /// piece that arrived or was dropped meanwhile cancels it at once.
    fn arm_delay(&self, number: u64, delay: i128) {
        let target: Arc<dyn TimerTarget> = Arc::new(DelayTimer {
            case: self.case.downgrade(),
            pair: self.pair,
            reader: self.side.peer(),
            piece: number,
        });
        let Some(timer) = self.case.arm_nanos(delay, target, WaitOp::WriteBytes) else {
            return;
        };
        let mut net = self.case.net.lock();
        let flying = self.outgoing(&mut net).and_then(|flow| {
            flow.in_flight
                .iter_mut()
                .find(|piece| piece.number == number && !piece.due)
        });
        if let Some(piece) = flying {
            piece.timer = Some(timer);
        } else {
            drop(net);
            let _: bool = timer.cancel();
        }
    }

    /// The delay of the piece `piece`, counted from 1 (D-2234), of a write
    /// that holds the turn (D-1843, D-2220): under `with_network_faults` a
    /// choice among [`DELAYS`], drawn with `net` released and taken again,
    /// whose choice not 0 writes the `delay` line (D-2216); otherwise none.
    /// In nanoseconds of the case's clock.
    fn drawn_delay<'a>(
        &'a self,
        me: &ExecCtx,
        net: MutexGuard<'a, CaseNet>,
        piece: usize,
    ) -> (MutexGuard<'a, CaseNet>, i128) {
        if !self.case.faults {
            return (net, 0);
        }
        drop(net);
        let choice =
            self.case
                .fault_choice(me, DELAYS.len(), "net::write_bytes", |choice, op, place| {
                    let span = DELAYS.get(choice).map_or("", |&(_, span)| span);
                    format!("  delay at {place} in {op}: piece {piece} arrives after {span}\n")
                });
        let delay = DELAYS.get(choice).map_or(0, |&(delay, _)| delay);
        (self.case.net.lock(), delay)
    }

    /// The reset that `with_network_faults` draws at the entry of a
    /// `read_bytes` or a `write_bytes` `op` (D-1843, D-2220): when the
    /// operation could go on, as `goes_on` says under the network's lock, a
    /// choice of two, drawn with that lock released, whose choice 1 writes
    /// the `reset` line (D-2216) and resets the connection harshly
    /// ([`Pair::reset_both`]). Whether it did; the operation then fails
    /// with the reset.
    fn reset_drawn(
        &self,
        me: &ExecCtx,
        op: &'static str,
        goes_on: impl FnOnce(&CaseNet) -> bool,
    ) -> bool {
        if !self.case.faults || !goes_on(&self.case.net.lock()) {
            return false;
        }
        let choice = self.case.fault_choice(me, 2, op, |_, op, place| {
            format!("  reset at {place} in {op}\n")
        });
        if choice == 0 {
            return false;
        }
        let mut woken = Vec::new();
        {
            let mut net = self.case.net.lock();
            if let Some(pair) = net.pairs.get_mut(&self.pair) {
                pair.reset_both(&mut woken);
            }
        }
        wake_all(woken);
        true
    }

    /// Gives up the read turn of the direction this end reads, releases the
    /// lock and wakes `woken` and the next read.
    fn give_read_turn(&self, mut net: MutexGuard<'_, CaseNet>, mut woken: Vec<Arc<Waiter>>) {
        if let Some(pair) = net.pairs.get_mut(&self.pair) {
            pair.read_by(self.side).pass_read_turn(&mut woken);
        }
        drop(net);
        wake_all(woken);
    }

    /// Gives up the turn of the direction this end writes, releases the lock
    /// and wakes `woken` and the next writer.
    fn give_turn(&self, mut net: MutexGuard<'_, CaseNet>, mut woken: Vec<Arc<Waiter>>) {
        if let Some(flow) = self.outgoing(&mut net) {
            flow.pass_turn(&mut woken);
        }
        drop(net);
        wake_all(woken);
    }
}

/// What a read answers, and the waiters its take settled, to be woken.
type ReadAnswer = (Result<Option<Vec<u8>>, NetError>, Vec<Arc<Waiter>>);

impl CaseConnection for SimConnection {
    fn read(&self, me: &ExecCtx, limit: i64) -> Worked<Option<Vec<u8>>> {
        let goes_on = |net: &CaseNet| {
            self.ends(net)
                .is_some_and(|(mine, _)| Self::failed(mine).is_none())
        };
        if self.reset_drawn(me, "net::read_bytes", goes_on) {
            return Ok(Err(NetError::fixed(KIND_CONNECTION_RESET)));
        }
        let most = usize::try_from(limit.max(1)).map_or(BLOCK, |limit| limit.min(BLOCK));
        let net = self.case.net.lock();
        let mut net = match self.take_read_turn(me, net)? {
            Ok(net) => net,
            Err(error) => return Ok(Err(error)),
        };
        loop {
            let (relocked, count) = self.drawn_size(me, net, most);
            net = relocked;
            if let Some((answer, woken)) = self.read_now(&mut net, count) {
                self.give_read_turn(net, woken);
                return Ok(answer);
            }
            let spot = Spot::Flow(self.pair, self.side, Line::Starved);
            let waited = wait(me, &self.case, net, spot, WaitOp::ReadBytes);
            net = self.case.net.lock();
            if waited.is_err() {
                // It took nothing (D-1000); the next read gets the turn.
                self.give_read_turn(net, Vec::new());
                return Err(Cancelled);
            }
        }
    }

    fn write(&self, me: &ExecCtx, data: &[u8]) -> Worked<()> {
        if data.is_empty() {
            let net = self.case.net.lock();
            // Nothing to send: as on the operating system's path, which makes
            // no system call for it, only a closed end fails, after the turn,
            // also after a fault's reset (D-2230).
            let closed = |net: &CaseNet| match self.ends(net) {
                Some((mine, _)) => mine.closed.then(|| NetError::fixed(KIND_CLOSED)),
                None => Some(NetError::fixed(KIND_CLOSED)),
            };
            return Ok(match self.take_turn(me, net, WaitOp::WriteBytes, closed)? {
                Ok(net) => {
                    self.give_turn(net, Vec::new());
                    Ok(())
                }
                Err(error) => Err(error),
            });
        }
        let fails = |net: &CaseNet| self.write_failure(net);
        // D-2220: an empty write draws nothing, a reset neither (D-2217).
        if self.reset_drawn(me, "net::write_bytes", |net| fails(net).is_none()) {
            return Ok(Err(NetError::fixed(KIND_CONNECTION_RESET)));
        }
        let net = self.case.net.lock();
        let net = match self.take_turn(me, net, WaitOp::WriteBytes, fails)? {
            Ok(net) => net,
            Err(error) => return Ok(Err(error)),
        };
        let (mut net, count) = self.drawn_pieces(me, net, data.len());
        let mut woken = Vec::new();
        for (index, piece) in even_pieces(data, count).enumerate() {
            if index > 0 {
                // D-2217, D-2218: a decision before each piece after the
                // first, with the turn of the direction kept and no lock
                // held, after the reads that the piece before served are
                // woken; then the check for a cancellation (D-2041).
                drop(net);
                wake_all(std::mem::take(&mut woken));
                case_hooks::decide_here(me, "net::write_bytes");
                let cancelled = cancel::check(me).is_err();
                net = self.case.net.lock();
                if cancelled {
                    // The pieces before were sent (D-1000).
                    self.give_turn(net, Vec::new());
                    return Err(Cancelled);
                }
            }
            if let Some(error) = fails(&net) {
                // A piece that cannot be delivered draws no delay (D-2220):
                // a fiber that acted at the decision before it closed or
                // reset the connection. The write fails, and the pieces
                // before stay delivered (D-2231).
                self.give_turn(net, woken);
                return Ok(Err(error));
            }
            let delay;
            (net, delay) = self.drawn_delay(me, net, index.saturating_add(1));
            (net, woken) = match self.deliver(me, net, piece, delay, woken, &fails)? {
                Ok(delivered) => delivered,
                Err(error) => return Ok(Err(error)),
            };
        }
        self.give_turn(net, woken);
        Ok(Ok(()))
    }

    fn shutdown_write(&self, me: &ExecCtx) -> Worked<()> {
        let net = self.case.net.lock();
        let fails = |net: &CaseNet| match self.ends(net) {
            Some((mine, _)) => Self::failed(mine),
            None => Some(NetError::fixed(KIND_CLOSED)),
        };
        // A second `shutdown_write` changes nothing and succeeds (D-2229).
        let mut net = match self.take_turn(me, net, WaitOp::ShutdownWrite, fails)? {
            Ok(net) => net,
            Err(error) => return Ok(Err(error)),
        };
        let mut woken = Vec::new();
        if let Some(pair) = net.pairs.get_mut(&self.pair) {
            pair.end_mut(self.side).shut = true;
            // The peer's read sees the end once the data before it is read.
            pair.read_by(self.side.peer())
                .wake_line(Line::Starved, &mut woken);
        }
        self.give_turn(net, woken);
        Ok(Ok(()))
    }

    fn close(&self) -> Result<(), NetError> {
        let mut woken = Vec::new();
        {
            let mut net = self.case.net.lock();
            let Some(pair) = net.pairs.get_mut(&self.pair) else {
                return Err(NetError::fixed(KIND_CLOSED));
            };
            if pair.end(self.side).closed {
                return Err(NetError::fixed(KIND_CLOSED));
            }
            pair.close_end(self.side, &mut woken);
        }
        wake_all(woken);
        Ok(())
    }
}

impl Drop for SimConnection {
    /// The finalizer's close (D-2225): an end dropped open closes, so when
    /// data sent to it was never read, its peer is reset and the peer's
    /// waiting reader woken; the entry goes with its last end.
    fn drop(&mut self) {
        let mut woken = Vec::new();
        {
            let mut net = self.case.net.lock();
            let Some(pair) = net.pairs.get_mut(&self.pair) else {
                return;
            };
            if !pair.end(self.side).closed {
                pair.close_end(self.side, &mut woken);
            }
            pair.end_mut(self.side).held = false;
            if pair.unheld() {
                net.pairs.remove(&self.pair);
            }
        }
        wake_all(woken);
    }
}
