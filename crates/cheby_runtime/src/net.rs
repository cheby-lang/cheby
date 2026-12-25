//! The `std::net` kernels (D-985, D-998 to D-1002, D-1062, D-1063):
//! TCP listeners and connections on the poller's socket seam
//! (`sched/io.rs`, D-984).
//!
//! - **Handles** (D-982, D-703): a `Listener` is runtime kind 46 and a
//!   `Connection` kind 47 (`abi::layout`), handle objects whose payload
//!   ([`ListenerState`], [`ConnectionState`]) is either the operating
//!   system's, which owns a [`NetSocket`], or a listener or connection of a
//!   case's simulated network ([`CaseListener`], [`CaseConnection`]),
//!   which only the code of controlled cases makes (D-2222, D-2092). Each
//!   kernel serves the variant it finds after the handle check. The
//!   finalizer drops the payload, which removes the socket from the poller
//!   and closes it; no socket sets `SO_LINGER`, so the close never waits.
//! - **Sockets on the poller** (D-983, D-984): every socket is a `mio`
//!   socket, non-blocking, registered once on its runtime's poller when it
//!   is made ([`NetSocket::new`]). `accept`, `connect`, `read_bytes` and
//!   `write_bytes` try their system call first and wait on the seam on
//!   `WouldBlock`; a cancellation interrupts the wait at once, and the seam
//!   checks for one before every try, so a cancelled `accept` or
//!   `read_bytes` has taken nothing, a cancelled `connect` drops its
//!   half-made socket, and a cancelled `write_bytes` may have sent a prefix
//!   (D-670, D-1000).
//! - **Several fibers** (D-1001): each socket has a read turn and a write
//!   turn (`sched/turn.rs`): reads and accepts are served one at a time,
//!   and so are writes, each held across its waits, so a `write_bytes` is
//!   atomic against other writes; a read and a write proceed at once.
//! - **Closing** (D-1063): `close` and `close_listener` take the socket out
//!   of its handle, close the seam's entry and both turns, which wakes every
//!   fiber parked on them with kind 12, and drop the handle's reference to
//!   the descriptor's owner ([`Owned`]). A system call that another worker
//!   is making holds its own reference for the length of the call, so the
//!   descriptor is closed when the last of them returns, never under a
//!   running call; those calls never block, so `close` never parks.
//! - **Name lookup** (D-983, D-1065, D-1165): a host that is not an IP
//!   address is resolved on the blocking pool as a detached job
//!   (`sched::blocking::run_blocking_detached`): a cancellation reaching the
//!   waiting fiber is delivered at once, the lookup runs to its end on its
//!   pool thread, and its result is dropped there. The job owns Rust data
//!   only (D-683). Every failure of name lookup is kind 11 (D-981).
//! - **Listening** (D-998, D-1036): through `socket2`, with `IPV6_V6ONLY`
//!   cleared for an IPv6 wildcard, `SO_REUSEADDR` on Unix and never on
//!   Windows, and a backlog of 128, as Rust's `std` and `mio` do
//!   (D-1183). `TCP_NODELAY` is set on every connection
//!   from `accept` and `connect` (D-1002).
//! - **Errors** (D-981, D-484): each kernel returns `Err((kind, message))`
//!   ([`NetError`]): 8 `ECONNREFUSED`; 9 `ECONNRESET`, `ECONNABORTED` and a
//!   socket's `EPIPE`, with macOS's `EPROTOTYPE` on a write that races the
//!   peer's reset (D-1184); 10 `EADDRINUSE`; 11 every
//!   failure of name lookup; 12 a closed handle; 13 a port outside 0 to
//!   65535 or a host that is empty or holds U+0000; 2 `EACCES` and `EPERM`
//!   from `bind`; every other failure 0 with the system's message.
//! - **Without a scheduler** (D-983, D-714): every kernel ends the program
//!   with a fatal runtime error that names its operation. Inside a case of a property, `listen`,
//!   `connect` and the TLS connect panic first, which ends the case
//!   (`socket_uncontrolled`, D-1969, D-2215).
//! - **Inside a case** (D-1842, D-2215, D-2222): on a runtime `listen` and
//!   `connect` take the case's simulated network through the hooks
//!   `net_listen` and `net_connect`, and every other kernel serves the
//!   handle's variant, so the network lives in `sched/case/net.rs` and a
//!   program without properties links none of it (D-2092). Every kernel
//!   but `local_port` is a decision point of the case: the handle check,
//!   the decision and the check for a cancellation come first, in D-2041's
//!   order (D-2218). The TLS connect takes the decision of a connect and
//!   fails with [`KIND_TLS`] (D-2226). Outside a case the operating
//!   system's path runs unchanged, at one load of the case word.
//! - **TLS** (D-1011, `net_tls.rs`): `sys_connect_tls` connects as
//!   `sys_connect` does, then runs the handshake on the poller, the host
//!   being the server name. D-1290: the session joins the
//!   connection's state, so `read_bytes`, `write_bytes`, `shutdown_write`
//!   and `close` work on it through the same kernels, under the same turns
//!   and with the same waits, which a cancellation interrupts at once
//!   (D-984). D-1291: `sys_connect_tls` answers kind 100
//!   ([`KIND_TLS`]) for a connection that cannot be secured and the kinds
//!   above for a failed system call; on a secured connection, records that
//!   are not valid TLS are kind 0 with `rustls`'s text. On Windows the
//!   kernel is fatal, as every socket kernel there is.
//!
//! An operating system's connection ([`OsConnection`]) is a Rust struct
//! behind the handle's payload pointer, so the read-ahead buffer that a later
//! `net::read_line` needs (D-1076) joins it, served under the read turn,
//! without changing the handle's layout or any kernel's signature.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, ToSocketAddrs};
use std::sync::Arc;

use parking_lot::Mutex;
#[cfg(not(target_family = "wasm"))]
use socket2::{Domain, Protocol, Socket, Type};

use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::fiber_ops::cancel::Cancelled;
use crate::fiber_ops::{decision_point, needs_scheduler, running};
use crate::handles::{self, HandleKind, HandlePayload};
use crate::io::{err_pair, os_message};
use crate::panic::fatal;
use crate::property::{self, Uncontrolled};
use crate::sched::Shared;
use crate::sched::blocking::run_blocking_detached;
use crate::sched::case_hooks;
use crate::sched::io::{Direction, IoHandle, is_closed_error};
use crate::sched::turn::{Turn, TurnError};
use crate::unwind::guard::guarded;
use crate::unwind::raise::raise_cancel;
use crate::{string, values};

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["net"];

/// The kind code of every other failure, with the system's message.
const KIND_OTHER: i64 = 0;
/// `io::is_permission_denied` (tier 1's kind 2), from `bind`.
const KIND_PERMISSION_DENIED: i64 = 2;
/// `io::is_connection_refused` (D-981).
pub(crate) const KIND_CONNECTION_REFUSED: i64 = 8;
/// `io::is_connection_reset` (D-981).
pub(crate) const KIND_CONNECTION_RESET: i64 = 9;
/// `io::is_address_in_use` (D-981).
pub(crate) const KIND_ADDRESS_IN_USE: i64 = 10;
/// `io::is_host_not_found` (D-981).
const KIND_HOST_NOT_FOUND: i64 = 11;
/// `io::is_closed` (D-981, D-1063).
pub(crate) const KIND_CLOSED: i64 = 12;
/// `io::is_invalid_input` (D-981).
pub(crate) const KIND_INVALID_INPUT: i64 = 13;
/// D-1291: a TLS connection that cannot be secured (a certificate the
/// roots do not vouch for, a name the certificate does not cover, an
/// alert, a peer that does not speak TLS, the end of the stream during the
/// handshake, a host that is not a valid server name), which `std::http`'s
/// `open` maps to the error for which `is_tls` holds; a failed system call
/// keeps D-981's kinds and is an IO failure. Outside `std::io`'s codes, as
/// `std::http`'s parse kernels' 400 and 431 are.
#[cfg(not(windows))]
const KIND_TLS: i64 = 100;

/// The listen backlog (D-1183): Rust's `std` and `mio`'s
/// `TcpListener::bind` use 128.
#[cfg(not(target_family = "wasm"))]
const BACKLOG: i32 = 128;

/// The most a read takes at once: the kernel's block (D-1062). `limit`
/// caps a read's result and never sizes an allocation above it.
pub(crate) const BLOCK: usize = 64 << 10;

/// The system call that failed, where the mapping of its error depends on
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// `bind`: `EACCES` and `EPERM` are tier 1's permission denied.
    Bind,
    /// Any other call.
    Other,
}

/// A failed network operation as Rust data: its kind code (D-981) and,
/// for kind 0 only, the system's message. A pool job may make it; the
/// fiber turns it into the `Err` pair ([`NetError::word`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NetError {
    pub(crate) kind: i64,
    pub(crate) message: String,
}

impl NetError {
    /// A failure of a kind with a predicate, whose text `std::io` fixes:
    /// the only kind of failure a case's network gives (D-2225).
    pub(crate) fn fixed(kind: i64) -> Self {
        Self {
            kind,
            message: String::new(),
        }
    }

    /// A failure of kind 0 with `message`.
    fn other(message: &str) -> Self {
        Self {
            kind: KIND_OTHER,
            message: message.to_owned(),
        }
    }

    /// The failure of the system call `op` (module documentation).
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "`io::ErrorKind` is non-exhaustive"
    )]
    fn of(error: &io::Error, op: Op) -> Self {
        if is_closed_error(error) {
            return Self::fixed(KIND_CLOSED);
        }
        let kind = match error.kind() {
            io::ErrorKind::ConnectionRefused => KIND_CONNECTION_REFUSED,
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => KIND_CONNECTION_RESET,
            io::ErrorKind::AddrInUse => KIND_ADDRESS_IN_USE,
            io::ErrorKind::PermissionDenied if op == Op::Bind => KIND_PERMISSION_DENIED,
            _ if is_platform_reset(error) => KIND_CONNECTION_RESET,
            _ => KIND_OTHER,
        };
        if kind == KIND_OTHER {
            Self::other(&os_message(error))
        } else {
            Self::fixed(kind)
        }
    }

    /// The `Err` pair, made on the fiber.
    fn word(&self) -> Word {
        err_pair(self.kind, &self.message)
    }
}

/// D-1184: a platform's variant of a named case maps with
/// that case. macOS answers a write that races the peer's reset with
/// `EPROTOTYPE` (41) where other systems give `EPIPE` or `ECONNRESET`, and
/// Windows answers a write after `shutdown_write` with `WSAESHUTDOWN`, so
/// they are kind 9 there.
fn is_platform_reset(error: &io::Error) -> bool {
    #[cfg(target_vendor = "apple")]
    {
        error.raw_os_error() == Some(libc::EPROTOTYPE)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(windows_sys::Win32::Networking::WinSock::WSAESHUTDOWN)
    }
    #[cfg(not(any(target_vendor = "apple", windows)))]
    {
        let _ = error;
        false
    }
}

/// The error of an operation on a closed handle.
fn closed() -> NetError {
    NetError::fixed(KIND_CLOSED)
}

/// What a [`NetSocket`]'s handle keeps of its descriptor: the socket, which
/// it deregisters and closes when the last reference goes (module
/// documentation, "Closing").
#[derive(Debug)]
pub(crate) struct Owned<S: mio::event::Source> {
    socket: S,
    /// The socket's entry on the poller, for the deregistration.
    io: IoHandle,
}

impl<S: mio::event::Source> Drop for Owned<S> {
    fn drop(&mut self) {
        // Then `socket` drops, which closes the descriptor.
        self.io.deregister(&mut self.socket);
    }
}

impl<S: mio::event::Source> Owned<S> {
    /// The socket, for a system call.
    pub(crate) fn socket(&self) -> &S {
        &self.socket
    }
}

/// A socket registered on its runtime's poller, with its read and write
/// turns (module documentation).
#[derive(Debug)]
pub(crate) struct NetSocket<S: mio::event::Source> {
    /// The seam's entry: waits, and the wake at a close.
    io: IoHandle,
    /// The descriptor's owner, `None` once closed. A system call holds a
    /// clone while it runs.
    socket: Mutex<Option<Arc<Owned<S>>>>,
    /// Reads, or accepts on a listener.
    reads: Turn,
    /// Writes and `shutdown_write`.
    writes: Turn,
}

impl<S: mio::event::Source> NetSocket<S> {
    /// Registers `socket` on `runtime`'s poller (D-984).
    ///
    /// # Errors
    ///
    /// The registration's error; `socket` is then closed.
    pub(crate) fn new(runtime: &Shared, mut socket: S) -> io::Result<Self> {
        let io = IoHandle::register(runtime, &mut socket)?;
        let owned = Arc::new(Owned {
            socket,
            io: io.share(),
        });
        Ok(Self {
            io,
            socket: Mutex::new(Some(owned)),
            reads: Turn::new(),
            writes: Turn::new(),
        })
    }

    /// The descriptor's owner for one system call, or the closed handle's
    /// error.
    pub(crate) fn current(&self) -> io::Result<Arc<Owned<S>>> {
        self.socket
            .lock()
            .clone()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "the socket is closed"))
    }

    /// Whether the handle was closed.
    fn is_closed(&self) -> bool {
        self.socket.lock().is_none()
    }

    /// The turn of `dir`.
    fn turn(&self, dir: Direction) -> &Turn {
        match dir {
            Direction::Read => &self.reads,
            Direction::Write => &self.writes,
        }
    }

    /// Runs `op` on the socket, waiting on the poller in `dir` while it
    /// would block. The descriptor's owner is held only during each call.
    /// The caller holds `dir`'s turn, or is the only user of the socket.
    fn wait_on<T>(
        &self,
        me: &ExecCtx,
        dir: Direction,
        op: &mut dyn FnMut(&S) -> io::Result<T>,
    ) -> Result<Result<T, NetError>, Cancelled> {
        let outcome = self.io.wait(me, dir, &mut || {
            let owned = self.current()?;
            op(owned.socket())
        })?;
        Ok(outcome.map_err(|error| {
            if self.is_closed() {
                closed()
            } else {
                NetError::of(&error, Op::Other)
            }
        }))
    }

    /// Runs `op` as [`NetSocket::wait_on`] does, under `dir`'s turn.
    fn serialized<T>(
        &self,
        me: &ExecCtx,
        dir: Direction,
        op: &mut dyn FnMut(&S) -> io::Result<T>,
    ) -> Result<Result<T, NetError>, Cancelled> {
        let _turn = match self.turn(dir).take(me) {
            Ok(turn) => turn,
            Err(TurnError::Cancelled) => return Err(Cancelled),
            Err(TurnError::Closed) => return Ok(Err(closed())),
        };
        self.wait_on(me, dir, op)
    }

    /// Closes the handle now (D-1063): wakes every fiber parked on it with
    /// kind 12 and gives up the handle's reference to the descriptor, which
    /// closes once no system call on it runs. Never waits.
    ///
    /// # Errors
    ///
    /// Kind 12 when it was already closed.
    pub(crate) fn close(&self) -> Result<(), NetError> {
        let Some(owned) = self.socket.lock().take() else {
            return Err(closed());
        };
        self.io.close();
        self.reads.close();
        self.writes.close();
        drop(owned);
        Ok(())
    }

    /// The seam's handle (for tests).
    #[cfg(test)]
    pub(crate) fn io(&self) -> &IoHandle {
        &self.io
    }

    /// The turn of `dir` (for tests).
    #[cfg(test)]
    pub(crate) fn turn_of(&self, dir: Direction) -> &Turn {
        self.turn(dir)
    }
}

/// An operating system's listener: the socket and the port it listens on,
/// kept so that `local_port` answers after a close too, with the port the
/// listener had (D-1186: `local_port` cannot
/// fail, D-998).
#[derive(Debug)]
pub(crate) struct OsListener {
    pub(crate) socket: NetSocket<mio::net::TcpListener>,
    pub(crate) port: u16,
}

/// An operating system's connection: the socket, and for a connection from
/// `sys_connect_tls` its TLS session (D-1290). A later
/// read-ahead buffer joins it (D-1076, module documentation).
#[derive(Debug)]
pub(crate) struct OsConnection {
    pub(crate) socket: NetSocket<mio::net::TcpStream>,
    /// The TLS session, through which every read, write and
    /// `shutdown_write` goes; `None` for a plain connection.
    #[cfg(not(windows))]
    pub(crate) tls: Option<crate::net_tls::TlsClient>,
}

/// What a kernel's work gives: its value or a failure, or the cancellation
/// that interrupted it (D-670).
pub(crate) type Worked<T> = Result<Result<T, NetError>, Cancelled>;

/// A listener of a case's simulated network (D-1842, D-2222): implemented
/// only by the code of controlled cases (`sched/case/net.rs`), which alone
/// builds its vtable, so an executable that never opens a case links none
/// of it (D-2092). Its failures are [`NetError`]s of the fixed kinds
/// (D-2225). Dropping it is the finalizer's close.
pub(crate) trait CaseListener: fmt::Debug + Send + Sync {
    /// The port it listens on, also after a close (D-1186).
    fn port(&self) -> u16;

    /// The next connection of its backlog, for `me`, the running fiber.
    fn accept(&self, me: &ExecCtx) -> Worked<Box<dyn CaseConnection>>;

    /// `close_listener` (D-1063): never waits.
    ///
    /// # Errors
    ///
    /// Kind 12 when it was already closed.
    fn close(&self) -> Result<(), NetError>;
}

/// A connection of a case's simulated network (D-1842, D-2222),
/// implemented, like [`CaseListener`], only by the code of controlled
/// cases. Dropping it is the finalizer's close.
pub(crate) trait CaseConnection: fmt::Debug + Send + Sync {
    /// `read_bytes`: at least one and at most `limit` bytes, or `None` at
    /// the end of the stream, for `me`, the running fiber.
    fn read(&self, me: &ExecCtx, limit: i64) -> Worked<Option<Vec<u8>>>;

    /// `write_bytes`: all of `data`.
    fn write(&self, me: &ExecCtx, data: &[u8]) -> Worked<()>;

    /// `shutdown_write`: the end of the stream, after every write before it.
    fn shutdown_write(&self, me: &ExecCtx) -> Worked<()>;

    /// `close` (D-1063): never waits.
    ///
    /// # Errors
    ///
    /// Kind 12 when it was already closed.
    fn close(&self) -> Result<(), NetError>;
}

/// A `Listener`'s payload: the operating system's listener, or one of a
/// case's network.
#[derive(Debug)]
pub(crate) enum ListenerState {
    /// The operating system's.
    Os(OsListener),
    /// A case's (D-2222).
    Case(Box<dyn CaseListener>),
}

impl HandlePayload for ListenerState {
    fn finalize(self, _: &mut dyn FnMut(Word)) {
        // Dropping the socket deregisters and closes it (D-982); a case's
        // listener closes through its own drop (D-2225).
    }
}

/// A `Connection`'s payload: the operating system's connection, or one of a
/// case's network.
#[derive(Debug)]
#[cfg_attr(
    not(windows),
    expect(
        clippy::large_enum_variant,
        reason = "only the inline TLS session, which Windows lacks, makes `Os` large; the handle \
                  boxes its payload already, so a second box would cost every connection outside \
                  a case an allocation and a load"
    )
)]
pub(crate) enum ConnectionState {
    /// The operating system's.
    Os(OsConnection),
    /// A case's (D-2222).
    Case(Box<dyn CaseConnection>),
}

impl HandlePayload for ConnectionState {
    fn finalize(self, _: &mut dyn FnMut(Word)) {
        // Dropping the socket deregisters and closes it (D-982); a case's
        // connection closes through its own drop (D-2225).
    }
}

/// What a lookup job returns: Rust data only (D-683).
struct Lookup {
    addresses: io::Result<Vec<SocketAddr>>,
    /// A test's view of the job (`hooks`).
    #[cfg(test)]
    probe: Option<Arc<hooks::LookupHook>>,
}

#[cfg(test)]
impl Drop for Lookup {
    fn drop(&mut self) {
        if let Some(probe) = &self.probe {
            probe.dropped(std::thread::current().id());
        }
    }
}

impl Lookup {
    /// The blocking-pool job: resolves `host` (D-983).
    fn run(host: &str, port: u16) -> Self {
        #[cfg(test)]
        if let Some(hook) = hooks::find(host) {
            let addresses = hook.run();
            return Self {
                addresses,
                probe: Some(hook),
            };
        }
        Self {
            addresses: (host, port)
                .to_socket_addrs()
                .map(Iterator::collect::<Vec<_>>),
            #[cfg(test)]
            probe: None,
        }
    }

    /// The addresses, or kind 11 for every failure, an empty answer
    /// included (D-981).
    fn into_addresses(mut self) -> Result<Vec<SocketAddr>, NetError> {
        match std::mem::replace(&mut self.addresses, Ok(Vec::new())) {
            Ok(addresses) if !addresses.is_empty() => Ok(addresses),
            Ok(_) | Err(_) => Err(NetError::fixed(KIND_HOST_NOT_FOUND)),
        }
    }
}

/// The addresses of `host` and `port` (`net.md` §Addresses): kind 13 for a
/// port outside 0 to 65535 or a host that is empty or holds U+0000; an IP
/// address as it is; a name resolved on the blocking pool, abandoned by a
/// cancellation (D-1065).
///
/// # Errors
///
/// [`Cancelled`] when a cancellation reached `me` before or during the
/// lookup.
fn resolve(
    me: &ExecCtx,
    host: &str,
    port: i64,
) -> Result<Result<Vec<SocketAddr>, NetError>, Cancelled> {
    let Ok(port) = u16::try_from(port) else {
        return Ok(Err(NetError::fixed(KIND_INVALID_INPUT)));
    };
    if host.is_empty() || host.contains('\0') {
        return Ok(Err(NetError::fixed(KIND_INVALID_INPUT)));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(Ok(vec![SocketAddr::new(ip, port)]));
    }
    let host = host.to_owned();
    let lookup = run_blocking_detached(me, move || Lookup::run(&host, port))?;
    Ok(lookup.into_addresses())
}

/// A listening socket on `address` (D-1183).
#[cfg(not(target_family = "wasm"))]
fn bind_listener(runtime: &Shared, address: SocketAddr) -> Result<OsListener, NetError> {
    let other = |error: io::Error| NetError::of(&error, Op::Other);
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )
    .map_err(other)?;
    if address.is_ipv6() && address.ip().is_unspecified() {
        socket.set_only_v6(false).map_err(other)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true).map_err(other)?;
    socket.set_nonblocking(true).map_err(other)?;
    socket
        .bind(&address.into())
        .map_err(|error| NetError::of(&error, Op::Bind))?;
    socket.listen(BACKLOG).map_err(other)?;
    let listener = mio::net::TcpListener::from_std(socket.into());
    let port = listener.local_addr().map_err(other)?.port();
    let socket = NetSocket::new(runtime, listener).map_err(other)?;
    Ok(OsListener { socket, port })
}

/// The browser build of the compiler never runs the runtime, and WASI has
/// no sockets to listen on (the playground spike).
#[cfg(target_family = "wasm")]
fn bind_listener(_runtime: &Shared, _address: SocketAddr) -> Result<OsListener, NetError> {
    Err(NetError::of(&io::ErrorKind::Unsupported.into(), Op::Other))
}

/// `listen`'s work: the first address `host` gives (`net.md` §`listen`).
pub(crate) fn listen_on(
    me: &ExecCtx,
    runtime: &Shared,
    host: &str,
    port: i64,
) -> Result<Result<OsListener, NetError>, Cancelled> {
    Ok(match resolve(me, host, port)? {
        Ok(addresses) => match addresses.first() {
            Some(&address) => bind_listener(runtime, address),
            None => Err(NetError::fixed(KIND_HOST_NOT_FOUND)),
        },
        Err(error) => Err(error),
    })
}

/// `accept`'s work: the next connection, under the listener's read turn,
/// so each connection goes to one fiber (D-1001).
pub(crate) fn accept_on(
    me: &ExecCtx,
    runtime: &Shared,
    listener: &OsListener,
) -> Result<Result<OsConnection, NetError>, Cancelled> {
    let accepted = listener
        .socket
        .serialized(me, Direction::Read, &mut |socket| {
            let (stream, _) = socket.accept()?;
            stream.set_nodelay(true)?;
            Ok(stream)
        })?;
    Ok(accepted.and_then(|stream| connection(runtime, stream)))
}

/// A connection's state over `stream`, registered on the poller.
fn connection(runtime: &Shared, stream: mio::net::TcpStream) -> Result<OsConnection, NetError> {
    NetSocket::new(runtime, stream)
        .map(|socket| OsConnection {
            socket,
            #[cfg(not(windows))]
            tls: None,
        })
        .map_err(|error| NetError::of(&error, Op::Other))
}

/// A socket whose connection to `address` has begun, as
/// `mio::net::TcpStream::connect` makes one, but for a loopback address one
/// that asks once (D-3150).
#[cfg(windows)]
fn start_connect(address: SocketAddr) -> io::Result<mio::net::TcpStream> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    socket.set_nonblocking(true)?;
    if address.ip().to_canonical().is_loopback() {
        ask_once(&socket);
    }
    match socket.connect(&address.into()) {
        Err(error) if error.kind() != io::ErrorKind::WouldBlock => Err(error),
        Ok(()) | Err(_) => Ok(mio::net::TcpStream::from_std(socket.into())),
    }
}

/// D-3150: makes `socket` send its connection request once. Windows sends it
/// again after a refusal, for two seconds, before it reports the refusal.
/// On a loopback address nothing is lost on the way, so the first answer
/// counts. A system that does not know the option keeps its own way.
#[cfg(windows)]
fn ask_once(socket: &Socket) {
    use std::os::windows::io::AsRawSocket;

    use windows_sys::Win32::Networking::WinSock::{
        SIO_TCP_INITIAL_RTO, SOCKET, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
        TCP_INITIAL_RTO_PARAMETERS, WSAIoctl,
    };
    let [once, _] = TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS.to_le_bytes();
    let parameters = TCP_INITIAL_RTO_PARAMETERS {
        Rtt: TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
        MaxSynRetransmissions: once,
    };
    let (Ok(raw), Ok(size)) = (
        SOCKET::try_from(socket.as_raw_socket()),
        u32::try_from(size_of::<TCP_INITIAL_RTO_PARAMETERS>()),
    ) else {
        return;
    };
    let mut returned = 0_u32;
    // SAFETY: a live socket; the call reads `parameters`, writes `returned`
    // and is not overlapped.
    let _ = unsafe {
        WSAIoctl(
            raw,
            SIO_TCP_INITIAL_RTO,
            (&raw const parameters).cast(),
            size,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
            None,
        )
    };
}

/// One connection attempt to `address`, waiting on the poller until it is
/// made or fails. A cancellation drops the half-made socket, which closes
/// it: no connection is left (D-1000).
fn connect_one(
    me: &ExecCtx,
    runtime: &Shared,
    address: SocketAddr,
) -> Result<Result<OsConnection, NetError>, Cancelled> {
    // A cancelled fiber sends no connection request (D-816's rule for
    // kernels that would wait).
    crate::fiber_ops::cancel::check(me)?;
    #[cfg(target_family = "wasm")]
    let stream: io::Result<mio::net::TcpStream> = {
        let _ = address;
        Err(io::ErrorKind::Unsupported.into())
    };
    #[cfg(not(any(windows, target_family = "wasm")))]
    let stream = mio::net::TcpStream::connect(address);
    #[cfg(windows)]
    let stream = start_connect(address);
    let stream = match stream {
        Ok(stream) => stream,
        Err(error) => return Ok(Err(NetError::of(&error, Op::Other))),
    };
    let state = match connection(runtime, stream) {
        Ok(state) => state,
        Err(error) => return Ok(Err(error)),
    };
    // Nobody else has the socket yet: no turn. `mio`'s way to learn the
    // outcome of a non-blocking connect: writable, then the pending error
    // or a peer address.
    let made = state.socket.wait_on(me, Direction::Write, &mut |socket| {
        if let Some(error) = socket.take_error()? {
            return Err(error);
        }
        match socket.peer_addr() {
            Ok(_) => socket.set_nodelay(true),
            Err(error) if error.kind() == io::ErrorKind::NotConnected => {
                Err(io::ErrorKind::WouldBlock.into())
            }
            // A connect that failed between the two calls: macOS answers
            // `EINVAL` here while the failure itself (`ECONNREFUSED`) is
            // still pending, so the pending error wins.
            Err(error) => Err(socket.take_error()?.unwrap_or(error)),
        }
    })?;
    Ok(made.map(|()| state))
}

/// `connect`'s work (`net.md` §`connect`): the addresses of `host` in the
/// order the system gives them, until one connects; when every one fails,
/// the last one's error.
pub(crate) fn connect_to(
    me: &ExecCtx,
    runtime: &Shared,
    host: &str,
    port: i64,
) -> Result<Result<OsConnection, NetError>, Cancelled> {
    let addresses = match resolve(me, host, port)? {
        Ok(addresses) => addresses,
        Err(error) => return Ok(Err(error)),
    };
    let mut last = NetError::fixed(KIND_HOST_NOT_FOUND);
    for address in addresses {
        match connect_one(me, runtime, address)? {
            Ok(state) => return Ok(Ok(state)),
            Err(error) => last = error,
        }
    }
    Ok(Err(last))
}

/// `read_bytes`'s work: at least one and at most `limit` bytes (below 1
/// counts as 1, D-298), at most [`BLOCK`], or `None` at the end of the
/// stream, under the read turn (D-999, D-1062).
pub(crate) fn read_on(
    me: &ExecCtx,
    connection: &OsConnection,
    limit: i64,
) -> Result<Result<Option<Vec<u8>>, NetError>, Cancelled> {
    let size = usize::try_from(limit.max(1)).map_or(BLOCK, |limit| limit.min(BLOCK));
    let mut buffer = vec![0_u8; size];
    #[cfg(not(windows))]
    let read = match &connection.tls {
        Some(tls) => tls_serialized(me, &connection.socket, Direction::Read, &mut |socket| {
            let mut socket = socket;
            tls.read(&mut socket, &mut buffer)
        })?,
        None => connection
            .socket
            .serialized(me, Direction::Read, &mut |socket| {
                let mut socket = socket;
                socket.read(&mut buffer)
            })?,
    };
    #[cfg(windows)]
    let read = connection
        .socket
        .serialized(me, Direction::Read, &mut |socket| {
            let mut socket = socket;
            socket.read(&mut buffer)
        })?;
    Ok(read.map(|count| {
        (count > 0).then(|| {
            buffer.truncate(count);
            buffer
        })
    }))
}

/// `write_bytes`'s work: all of `data`, under the write turn, held across
/// the waits, so no other write interleaves (D-999, D-1001). A cancellation
/// between two system calls leaves a prefix sent (D-1000).
pub(crate) fn write_on(
    me: &ExecCtx,
    connection: &OsConnection,
    data: &[u8],
) -> Result<Result<(), NetError>, Cancelled> {
    let socket = &connection.socket;
    let _turn = match socket.writes.take(me) {
        Ok(turn) => turn,
        Err(TurnError::Cancelled) => return Err(Cancelled),
        Err(TurnError::Closed) => return Ok(Err(closed())),
    };
    #[cfg(not(windows))]
    if let Some(tls) = &connection.tls {
        return tls_write(me, socket, tls, data);
    }
    let mut rest = data;
    while !rest.is_empty() {
        // D-3151: Windows takes a piece of any size at once while its buffer
        // has room, so there a whole write would never wait for the peer.
        let piece = if cfg!(windows) {
            rest.get(..BLOCK).unwrap_or(rest)
        } else {
            rest
        };
        let written = socket.wait_on(me, Direction::Write, &mut |stream| {
            let mut stream = stream;
            stream.write(piece)
        })?;
        match written {
            Ok(0) => {
                return Ok(Err(NetError::other(
                    "the operating system accepted no bytes",
                )));
            }
            Ok(count) => rest = rest.get(count..).unwrap_or_default(),
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(()))
}

/// `shutdown_write`'s work, under the write turn, so it follows every
/// write that reached the connection first (D-1185: it
/// waits for a write in progress, which may itself wait on the peer, and
/// never cuts one short).
pub(crate) fn shutdown_on(
    me: &ExecCtx,
    connection: &OsConnection,
) -> Result<Result<(), NetError>, Cancelled> {
    let socket = &connection.socket;
    let _turn = match socket.writes.take(me) {
        Ok(turn) => turn,
        Err(TurnError::Cancelled) => return Err(Cancelled),
        Err(TurnError::Closed) => return Ok(Err(closed())),
    };
    // A TLS session sends `close_notify` first, after every record a write
    // queued (D-1290).
    #[cfg(not(windows))]
    if let Some(tls) = &connection.tls {
        tls.close_notify();
        let sent = tls_wait(me, socket, Direction::Write, &mut |stream| {
            let mut stream = stream;
            tls.flush(&mut stream)
        })?;
        if let Err(error) = sent {
            return Ok(Err(error));
        }
    }
    Ok(match socket.current() {
        Ok(owned) => owned
            .socket()
            .shutdown(Shutdown::Write)
            .map_err(|error| NetError::of(&error, Op::Other)),
        Err(_) => Err(closed()),
    })
}

/// Why a run of TLS steps failed: as a failed system call, or as TLS.
#[cfg(not(windows))]
#[derive(Debug)]
enum TlsError {
    /// A system call failed, or the handle was closed.
    Net(NetError),
    /// `rustls`'s text.
    Tls(String),
}

/// A connection that cannot be secured (D-1291).
#[cfg(not(windows))]
fn not_secured(text: String) -> NetError {
    NetError {
        kind: KIND_TLS,
        message: text,
    }
}

/// Runs a TLS `step` on `socket` until it is done, waiting on the poller
/// in the direction it names each time it is blocked, starting with
/// `first` (`net_tls.rs`). A cancellation interrupts every wait at once
/// (D-984). The caller holds the turn of each direction the step uses for
/// its own ends, or is the only user of the socket.
#[cfg(not(windows))]
fn tls_steps<T>(
    me: &ExecCtx,
    socket: &NetSocket<mio::net::TcpStream>,
    first: Direction,
    step: &mut dyn FnMut(
        &mio::net::TcpStream,
    ) -> Result<crate::net_tls::Step<T>, crate::net_tls::Failure>,
) -> Result<Result<T, TlsError>, Cancelled> {
    use crate::net_tls::{Failure, Step};
    let mut dir = first;
    loop {
        let want = dir;
        let mut next = None;
        let mut failure = None;
        let outcome = socket.wait_on(me, want, &mut |stream| match step(stream) {
            Ok(Step::Done(value)) => Ok(Some(value)),
            Ok(Step::Blocked(blocked)) if blocked == want => Err(io::ErrorKind::WouldBlock.into()),
            Ok(Step::Blocked(blocked)) => {
                next = Some(blocked);
                Ok(None)
            }
            Err(Failure::Io(error)) => Err(error),
            Err(Failure::Tls(text)) => {
                failure = Some(text);
                Ok(None)
            }
        })?;
        match outcome {
            Ok(Some(value)) => return Ok(Ok(value)),
            Err(error) => return Ok(Err(TlsError::Net(error))),
            Ok(None) => {}
        }
        if let Some(text) = failure {
            return Ok(Err(TlsError::Tls(text)));
        }
        if let Some(blocked) = next {
            dir = blocked;
        }
    }
}

/// [`tls_steps`] on a secured connection: records that are not valid TLS
/// are kind 0 with `rustls`'s text (D-1291).
#[cfg(not(windows))]
fn tls_wait<T>(
    me: &ExecCtx,
    socket: &NetSocket<mio::net::TcpStream>,
    first: Direction,
    step: &mut dyn FnMut(
        &mio::net::TcpStream,
    ) -> Result<crate::net_tls::Step<T>, crate::net_tls::Failure>,
) -> Result<Result<T, NetError>, Cancelled> {
    Ok(
        tls_steps(me, socket, first, step)?.map_err(|error| match error {
            TlsError::Net(error) => error,
            TlsError::Tls(text) => NetError::other(&text),
        }),
    )
}

/// [`tls_wait`] under the turn of `dir`, as [`NetSocket::serialized`] runs
/// a plain socket's call.
#[cfg(not(windows))]
fn tls_serialized<T>(
    me: &ExecCtx,
    socket: &NetSocket<mio::net::TcpStream>,
    dir: Direction,
    step: &mut dyn FnMut(
        &mio::net::TcpStream,
    ) -> Result<crate::net_tls::Step<T>, crate::net_tls::Failure>,
) -> Result<Result<T, NetError>, Cancelled> {
    let _turn = match socket.turn(dir).take(me) {
        Ok(turn) => turn,
        Err(TurnError::Cancelled) => return Err(Cancelled),
        Err(TurnError::Closed) => return Ok(Err(closed())),
    };
    tls_wait(me, socket, dir, step)
}

/// `write_on`'s work on a TLS connection, under the write turn the caller
/// holds: all of `data` taken by the session, then everything it queued
/// sent. A cancellation between two waits leaves a prefix sent and may
/// leave records queued, which the next write or `shutdown_write` sends
/// first (D-1000).
#[cfg(not(windows))]
fn tls_write(
    me: &ExecCtx,
    socket: &NetSocket<mio::net::TcpStream>,
    tls: &crate::net_tls::TlsClient,
    data: &[u8],
) -> Result<Result<(), NetError>, Cancelled> {
    let mut rest = data;
    while !rest.is_empty() {
        let taken = tls_wait(me, socket, Direction::Write, &mut |stream| {
            let mut stream = stream;
            tls.write(&mut stream, rest)
        })?;
        match taken {
            Ok(0) => return Ok(Err(NetError::other("the TLS session accepted no bytes"))),
            Ok(count) => rest = rest.get(count..).unwrap_or_default(),
            Err(error) => return Ok(Err(error)),
        }
    }
    tls_wait(me, socket, Direction::Write, &mut |stream| {
        let mut stream = stream;
        tls.flush(&mut stream)
    })
}

/// `sys_connect_tls`'s work (D-1011): a connection as [`connect_to`] makes
/// one, then the handshake with `config` on the poller, `host` being the
/// server name. Nobody else has the socket during the handshake, so it
/// takes no turn. A failed handshake or a cancellation drops the
/// connection, which closes it; no plain connection is ever handed out.
#[cfg(not(windows))]
pub(crate) fn connect_tls_to(
    me: &ExecCtx,
    runtime: &Shared,
    host: &str,
    port: i64,
    config: &Arc<rustls::ClientConfig>,
) -> Result<Result<OsConnection, NetError>, Cancelled> {
    use crate::net_tls::{Failure, TlsClient};
    let mut state = match connect_to(me, runtime, host, port)? {
        Ok(state) => state,
        Err(error) => return Ok(Err(error)),
    };
    let tls = match TlsClient::new(config, host) {
        Ok(tls) => tls,
        Err(Failure::Io(error)) => return Ok(Err(NetError::of(&error, Op::Other))),
        Err(Failure::Tls(text)) => return Ok(Err(not_secured(text))),
    };
    let secured = tls_steps(me, &state.socket, Direction::Write, &mut |stream| {
        let mut stream = stream;
        tls.handshake(&mut stream)
    })?;
    match secured {
        Ok(()) => {
            state.tls = Some(tls);
            Ok(Ok(state))
        }
        Err(TlsError::Net(error)) => Ok(Err(error)),
        Err(TlsError::Tls(text)) => Ok(Err(not_secured(text))),
    }
}

/// The running fiber of a kernel's `ctx` and its runtime, or the fatal
/// error that names `operation` when the entry runs no scheduler (D-983,
/// D-714).
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block.
unsafe fn scheduled<'a>(ctx: *mut ExecCtx, operation: &str) -> (&'a ExecCtx, &'a Arc<Shared>) {
    // SAFETY: forwarded from the caller.
    let me = unsafe { running(ctx) };
    match me.sched.runtime() {
        Some(runtime) => (me, runtime),
        None => needs_scheduler(operation),
    }
}

/// The socket panic of a kernel that opens a socket in a case of a
/// property on the thread backend, which has no runtime and so no
/// simulated network until M6 (D-1969, D-2215, D-2036): the case's ending
/// (D-1997, D-2049), checked first, before the scheduler rule and before
/// any socket is made: `net::listen`, `net::connect` and the TLS connect.
/// On a runtime nothing: a case's socket kernels take its network there.
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block.
unsafe fn socket_uncontrolled(ctx: *mut ExecCtx) {
    // SAFETY: forwarded from the caller.
    let me = unsafe { running(ctx) };
    if me.sched.runtime().is_none() {
        property::uncontrolled(me, Uncontrolled::Socket);
    }
}

/// The entry of a kernel of `std::net` that reads `handle`, a live
/// handle of `kind` (D-2218, D-2041): inside a case, the handle check,
/// the decision of the operation `op` and the check for a cancellation,
/// in that order, then the payload; outside a case one load and the
/// payload.
///
/// # Safety
///
/// `ctx` is `me`, the running fiber's control block, reached through an
/// `@std_context` wrapper, inside the kernel's guard; `handle` is a live
/// handle of `kind` whose payload is `P`, borrowed for `'a`.
unsafe fn entered<'a, P: HandlePayload>(
    ctx: *mut ExecCtx,
    me: &ExecCtx,
    handle: Word,
    kind: HandleKind,
    op: &'static str,
) -> &'a P {
    // SAFETY: forwarded from the caller.
    unsafe { decision_point(ctx, me, Some((handle, kind)), op) };
    // SAFETY: forwarded from the caller; checked in a case just above.
    unsafe { handles::payload::<P>(handle, kind) }
}

/// The text of a borrowed `String` argument.
///
/// # Safety
///
/// `text` is the uniform word of a live `String`, borrowed.
unsafe fn str_arg<'a>(text: Word) -> &'a str {
    // SAFETY: forwarded from the caller.
    unsafe { string::as_str_unchecked(text) }
        .unwrap_or_else(|| fatal(format_args!("{text:#x} is not a String")))
}

/// The payload of a borrowed `Listener`, checked inside a case (D-1840,
/// D-2055): a `Listener` from outside the case raises the handle panic,
/// before anything else the kernel does. Unchecked for a null `ctx`, a
/// Rust caller with no fiber. For `local_port`, the one kernel of
/// `std::net` that is no decision point (D-2218); the others check
/// through [`entered`].
///
/// # Safety
///
/// `listener` is a live `Listener` handle, borrowed for `'a`; `ctx` is
/// null or the running fiber, reached through an `@std_context` wrapper,
/// inside the kernel's guard.
unsafe fn listener_of<'a>(ctx: *mut ExecCtx, listener: Word) -> &'a ListenerState {
    // SAFETY: forwarded from the caller.
    match unsafe { ctx.as_ref() } {
        // SAFETY: forwarded from the caller.
        Some(me) => unsafe {
            handles::payload_in::<ListenerState>(me, listener, HandleKind::Listener)
        },
        // SAFETY: forwarded from the caller.
        None => unsafe { handles::payload::<ListenerState>(listener, HandleKind::Listener) },
    }
}

/// The outcome of a kernel's work as its `Result` word: a cancellation
/// raises (D-670), a failure is the `Err` pair, and `ok` builds the value.
fn outcome<T>(
    ctx: *mut ExecCtx,
    result: Result<Result<T, NetError>, Cancelled>,
    ok: impl FnOnce(T) -> Word,
) -> Word {
    match result {
        Ok(Ok(value)) => values::ok(ok(value)),
        Ok(Err(error)) => error.word(),
        Err(Cancelled) => raise_cancel(Some(ctx)),
    }
}

/// `net::listen`'s kernel: a `Listener` on the first address of `host`
/// and `port` (D-998); inside a case on a runtime, a listener of the
/// case's simulated network, after the decision of D-2218 (D-1842,
/// D-2215).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `host` is a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_listen(
    ctx: *mut ExecCtx,
    host: Word,
    port: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        unsafe { socket_uncontrolled(ctx) };
        // SAFETY: forwarded from the caller.
        let (me, runtime) = unsafe { scheduled(ctx, "net::listen") };
        // SAFETY: forwarded from the caller; no handle is read.
        unsafe { decision_point(ctx, me, None, "net::listen") };
        // SAFETY: forwarded from the caller.
        let host = unsafe { str_arg(host) };
        let result = match case_hooks::of(me) {
            Some(case) => Ok(case.net_listen(me, host, port).map(ListenerState::Case)),
            None => listen_on(me, runtime, host, port).map(|made| made.map(ListenerState::Os)),
        };
        outcome(ctx, result, |state| {
            // SAFETY: the running fiber's context.
            unsafe { handles::new_handle(ctx, HandleKind::Listener, state) }
        })
    })
}

/// `net::local_port`'s kernel: the port the listener listens on.
///
/// # Safety
///
/// `listener` is a live `Listener`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_local_port(ctx: *mut ExecCtx, listener: Word) -> i64 {
    guarded(guard_ctx(ctx), || {
        // SAFETY: forwarded from the caller.
        i64::from(match unsafe { listener_of(ctx, listener) } {
            ListenerState::Os(listener) => listener.port,
            ListenerState::Case(listener) => listener.port(),
        })
    })
}

/// The context a guard gets: `None` for a null `ctx`, when the current
/// fiber is used.
fn guard_ctx(ctx: *mut ExecCtx) -> Option<*mut ExecCtx> {
    (!ctx.is_null()).then_some(ctx)
}

/// `net::accept`'s kernel: the next connection, waiting on the poller,
/// or in a case on the listener's backlog (D-2218, D-2225).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `listener` is a live `Listener`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_accept(ctx: *mut ExecCtx, listener: Word) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, runtime) = unsafe { scheduled(ctx, "net::accept") };
        // SAFETY: forwarded from the caller.
        let listener: &ListenerState =
            unsafe { entered(ctx, me, listener, HandleKind::Listener, "net::accept") };
        let result = match listener {
            ListenerState::Os(listener) => {
                accept_on(me, runtime, listener).map(|made| made.map(ConnectionState::Os))
            }
            ListenerState::Case(listener) => listener
                .accept(me)
                .map(|made| made.map(ConnectionState::Case)),
        };
        outcome(ctx, result, |state| {
            // SAFETY: the running fiber's context.
            unsafe { handles::new_handle(ctx, HandleKind::Connection, state) }
        })
    })
}

/// `net::connect`'s kernel: a connection to `host` and `port`; inside a
/// case on a runtime, one of the case's simulated network, after the
/// decision of D-2218 (D-1842, D-2215).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `host` is a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_connect(
    ctx: *mut ExecCtx,
    host: Word,
    port: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        unsafe { socket_uncontrolled(ctx) };
        // SAFETY: forwarded from the caller.
        let (me, runtime) = unsafe { scheduled(ctx, "net::connect") };
        // SAFETY: forwarded from the caller; no handle is read.
        unsafe { decision_point(ctx, me, None, "net::connect") };
        // SAFETY: forwarded from the caller.
        let host = unsafe { str_arg(host) };
        let result = match case_hooks::of(me) {
            Some(case) => case
                .net_connect(me, host, port)
                .map(|made| made.map(ConnectionState::Case)),
            None => connect_to(me, runtime, host, port).map(|made| made.map(ConnectionState::Os)),
        };
        outcome(ctx, result, |state| {
            // SAFETY: the running fiber's context.
            unsafe { handles::new_handle(ctx, HandleKind::Connection, state) }
        })
    })
}

/// `net::read_bytes`'s kernel: `Some(Bytes)` or `None` at the end.
///
/// # Safety
///
/// `ctx` is the running fiber's context; `connection` is a live
/// `Connection`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_read_bytes(
    ctx: *mut ExecCtx,
    connection: Word,
    limit: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, _) = unsafe { scheduled(ctx, "net::read_bytes") };
        // SAFETY: forwarded from the caller.
        let connection: &ConnectionState = unsafe {
            entered(
                ctx,
                me,
                connection,
                HandleKind::Connection,
                "net::read_bytes",
            )
        };
        let result = match connection {
            ConnectionState::Os(connection) => read_on(me, connection, limit),
            ConnectionState::Case(connection) => connection.read(me, limit),
        };
        outcome(ctx, result, |data| match data {
            Some(data) => values::some(values::bytes(&data)),
            None => values::none(),
        })
    })
}

/// `net::write_bytes`'s kernel: writes all of `data`.
///
/// # Safety
///
/// `ctx` is the running fiber's context; `connection` is a live
/// `Connection` and `data` a live `Bytes`, both borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_write_bytes(
    ctx: *mut ExecCtx,
    connection: Word,
    data: Word,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, _) = unsafe { scheduled(ctx, "net::write_bytes") };
        // SAFETY: forwarded from the caller.
        let connection: &ConnectionState = unsafe {
            entered(
                ctx,
                me,
                connection,
                HandleKind::Connection,
                "net::write_bytes",
            )
        };
        // SAFETY: forwarded from the caller: the caller keeps `data` live
        // and unchanged for the whole call, waits included.
        let data = unsafe { values::bytes_of(data) };
        let result = match connection {
            ConnectionState::Os(connection) => write_on(me, connection, data),
            ConnectionState::Case(connection) => connection.write(me, data),
        };
        outcome(ctx, result, |()| values::nil())
    })
}

/// `net::shutdown_write`'s kernel.
///
/// # Safety
///
/// `ctx` is the running fiber's context; `connection` is a live
/// `Connection`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_shutdown_write(
    ctx: *mut ExecCtx,
    connection: Word,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, _) = unsafe { scheduled(ctx, "net::shutdown_write") };
        // SAFETY: forwarded from the caller.
        let connection: &ConnectionState = unsafe {
            entered(
                ctx,
                me,
                connection,
                HandleKind::Connection,
                "net::shutdown_write",
            )
        };
        let result = match connection {
            ConnectionState::Os(connection) => shutdown_on(me, connection),
            ConnectionState::Case(connection) => connection.shutdown_write(me),
        };
        outcome(ctx, result, |()| values::nil())
    })
}

/// `net::close`'s kernel (D-1063): the close itself never parks; in a
/// case its decision may pass the turn first (D-2218).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `connection` is a live
/// `Connection`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_close(ctx: *mut ExecCtx, connection: Word) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, _) = unsafe { scheduled(ctx, "net::close") };
        // SAFETY: forwarded from the caller.
        let connection: &ConnectionState =
            unsafe { entered(ctx, me, connection, HandleKind::Connection, "net::close") };
        let closed = match connection {
            ConnectionState::Os(connection) => connection.socket.close(),
            ConnectionState::Case(connection) => connection.close(),
        };
        outcome(ctx, Ok(closed), |()| values::nil())
    })
}

/// `net::close_listener`'s kernel (D-1063): the close itself never parks;
/// in a case its decision may pass the turn first (D-2218).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `listener` is a live `Listener`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_close_listener(
    ctx: *mut ExecCtx,
    listener: Word,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let (me, _) = unsafe { scheduled(ctx, "net::close_listener") };
        // SAFETY: forwarded from the caller.
        let listener: &ListenerState = unsafe {
            entered(
                ctx,
                me,
                listener,
                HandleKind::Listener,
                "net::close_listener",
            )
        };
        let closed = match listener {
            ListenerState::Os(listener) => listener.socket.close(),
            ListenerState::Case(listener) => listener.close(),
        };
        outcome(ctx, Ok(closed), |()| values::nil())
    })
}

/// The package-visible `sys_connect_tls`'s kernel (D-985, D-1011): a
/// `Connection` to `host` and `port` secured by TLS, after the checks every
/// socket kernel makes (D-1182). Kind 100 for a connection that cannot be
/// secured (D-1291). Inside a case on a runtime it takes the decision of a
/// connect and then fails with kind 100, with no listener needed and
/// nothing sent, since nothing in a case speaks TLS (D-2226). On Windows
/// it ends the program with a fatal runtime error, as every socket kernel
/// there does (D-983).
///
/// # Safety
///
/// `ctx` is the running fiber's context; `host` is a live `String`,
/// borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_net_sys_connect_tls(
    ctx: *mut ExecCtx,
    host: Word,
    port: i64,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        unsafe { socket_uncontrolled(ctx) };
        // SAFETY: forwarded from the caller.
        let (me, runtime) = unsafe { scheduled(ctx, "net::connect_tls") };
        // SAFETY: forwarded from the caller.
        let host = unsafe { str_arg(host) };
        #[cfg(windows)]
        {
            let _ = (me, runtime, host, port);
            needs_scheduler("net::connect_tls")
        }
        #[cfg(not(windows))]
        {
            // SAFETY: forwarded from the caller; no handle is read.
            unsafe { decision_point(ctx, me, None, "net::connect") };
            if case_hooks::of(me).is_some() {
                let refused = not_secured(String::from("nothing in a case speaks TLS"));
                return refused.word();
            }
            let result = match crate::net_tls::config() {
                Ok(config) => connect_tls_to(me, runtime, host, port, config),
                Err(crate::net_tls::Failure::Tls(text)) => Ok(Err(not_secured(text))),
                Err(crate::net_tls::Failure::Io(error)) => Ok(Err(NetError::of(&error, Op::Other))),
            };
            outcome(ctx, result, |state| {
                // SAFETY: the running fiber's context.
                unsafe {
                    handles::new_handle(ctx, HandleKind::Connection, ConnectionState::Os(state))
                }
            })
        }
    })
}

/// One kernel: symbol, address, C parameter types after the context
/// pointer, and C result type.
type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// The `std::net` kernels; every one takes the running fiber's context
/// (`@std_context`, D-692).
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
fn all() -> [Entry; 10] {
    const W: &str = "Word";
    const I: &str = "i64";
    [
        (
            "cheby_net_sys_listen",
            cheby_net_sys_listen as *const u8,
            &[W, I],
            W,
        ),
        (
            "cheby_net_sys_local_port",
            cheby_net_sys_local_port as *const u8,
            &[W],
            I,
        ),
        (
            "cheby_net_sys_accept",
            cheby_net_sys_accept as *const u8,
            &[W],
            W,
        ),
        (
            "cheby_net_sys_connect",
            cheby_net_sys_connect as *const u8,
            &[W, I],
            W,
        ),
        (
            "cheby_net_sys_read_bytes",
            cheby_net_sys_read_bytes as *const u8,
            &[W, I],
            W,
        ),
        (
            "cheby_net_sys_write_bytes",
            cheby_net_sys_write_bytes as *const u8,
            &[W, W],
            W,
        ),
        (
            "cheby_net_sys_shutdown_write",
            cheby_net_sys_shutdown_write as *const u8,
            &[W],
            W,
        ),
        (
            "cheby_net_sys_close",
            cheby_net_sys_close as *const u8,
            &[W],
            W,
        ),
        (
            "cheby_net_sys_close_listener",
            cheby_net_sys_close_listener as *const u8,
            &[W],
            W,
        ),
        (
            "cheby_net_sys_connect_tls",
            cheby_net_sys_connect_tls as *const u8,
            &[W, I],
            W,
        ),
    ]
}

/// Appends the `std::net` kernels, with their addresses, to `out` (plan
/// §4.3.3), and registers the kinds 46 and 47 (D-982).
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    handles::register();
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The C signatures of every `std::net` kernel after the context pointer,
/// for the cross-check against `std/` in `symbols.rs`.
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    all()
        .iter()
        .map(|kernel| (kernel.0, kernel.2, kernel.3))
        .collect()
}

/// Test hooks of name lookup, keyed by host name in a static (D-686: no
/// thread-local storage outside `tls`): a hooked host's lookup job waits on a
/// gate the test opens, then answers the hook's addresses, and the hook
/// records when and on which thread the job's result was dropped.
#[cfg(test)]
pub(crate) mod hooks {
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread::ThreadId;

    use parking_lot::{Condvar, Mutex};

    /// One hooked host.
    #[derive(Debug, Default)]
    pub(crate) struct LookupHook {
        pub(crate) host: String,
        /// What the lookup answers; empty is a failure.
        pub(crate) addresses: Vec<SocketAddr>,
        /// Opened by the test; the job waits for it.
        gate: Mutex<bool>,
        opened: Condvar,
        /// The job started, on this thread.
        pub(crate) started_on: Mutex<Option<ThreadId>>,
        pub(crate) started: AtomicBool,
        /// The job's result was dropped this many times, last on this
        /// thread.
        pub(crate) drops: AtomicUsize,
        pub(crate) dropped_on: Mutex<Option<ThreadId>>,
    }

    impl LookupHook {
        /// A hook for `host` answering `addresses`, its gate open or
        /// closed.
        pub(crate) fn new(host: &str, addresses: Vec<SocketAddr>, open: bool) -> Arc<Self> {
            Arc::new(Self {
                host: host.to_owned(),
                addresses,
                gate: Mutex::new(open),
                ..Self::default()
            })
        }

        /// The job's side: waits for the gate, then answers.
        pub(crate) fn run(&self) -> std::io::Result<Vec<SocketAddr>> {
            *self.started_on.lock() = Some(std::thread::current().id());
            self.started.store(true, Ordering::SeqCst);
            let mut open = self.gate.lock();
            while !*open {
                self.opened.wait(&mut open);
            }
            if self.addresses.is_empty() {
                Err(std::io::Error::other("no such host"))
            } else {
                Ok(self.addresses.clone())
            }
        }

        /// Opens the gate.
        pub(crate) fn open(&self) {
            *self.gate.lock() = true;
            self.opened.notify_all();
        }

        /// The job's result was dropped on `thread`.
        pub(crate) fn dropped(&self, thread: ThreadId) {
            *self.dropped_on.lock() = Some(thread);
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The installed hooks.
    static HOOKS: Mutex<Vec<Arc<LookupHook>>> = Mutex::new(Vec::new());

    /// Installs `hook` until [`remove`].
    pub(crate) fn install(hook: &Arc<LookupHook>) {
        HOOKS.lock().push(Arc::clone(hook));
    }

    /// Removes `hook`.
    pub(crate) fn remove(hook: &Arc<LookupHook>) {
        HOOKS.lock().retain(|known| !Arc::ptr_eq(known, hook));
    }

    /// The hook of `host`, if one is installed.
    pub(crate) fn find(host: &str) -> Option<Arc<LookupHook>> {
        HOOKS.lock().iter().find(|hook| hook.host == host).cloned()
    }
}

#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;
