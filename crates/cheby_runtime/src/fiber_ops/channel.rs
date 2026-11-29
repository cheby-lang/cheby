//! Channels (D-054, D-670, D-672, D-704, architecture §7.2): Go's `hchan`,
//! and the kernels `new`, `send` and `receive` of `std::channel`.
//!
//! A channel ([`Chan`]) is a lock over a FIFO buffer of up to `cap` values
//! and two FIFO queues of waiting fibers: receivers waiting for a value,
//! and senders waiting with theirs. Its `Sender` (kind 40) and `Receiver`
//! (kind 41) handles each hold it; every copy of a handle is the same
//! object, so the handle's finalizer runs when its last copy goes, which
//! closes that side of the channel (D-054, D-672).
//!
//! - **Waiters are intrusive wait nodes on the waiting fiber's own stack**
//!   (`sched::WaitNode`, whose payload is the value cell): Cheby stacks
//!   never move (D-124), and a node is unlinked before its fiber leaves the
//!   node's frame. A waker claims a node by a compare-and-swap of its state
//!   `Waiting -> Claimed` (or `Closed`), under the channel lock, before it
//!   touches the value cell; it hands the value over and only then, after
//!   unlocking, wakes the fiber. The cancellation walk races it with its
//!   own swap `Waiting -> Cancelled`, under the fiber's lock (D-706): a
//!   waker skips a node the walk won (`WaitQueue::pop_settled`), and the
//!   cancelled fiber unlinks its node itself if it is still linked.
//! - **A waiter checks for cancellation before it parks** (D-102): after
//!   `sched::begin_park` it links its node and publishes it under its fiber
//!   lock (`cancel::publish`), which refuses if a cancellation reached the
//!   fiber; it then unlinks the node and raises instead of parking.
//! - **What a cancelled wait leaves** (D-670): a cancelled `send` has not
//!   enqueued its value, which it releases as it unwinds; a cancelled
//!   `receive` takes nothing, so the value goes to another receiver.
//! - **The fiber parks with the channel lock** (`AfterSwitch::Park`): its
//!   worker releases the lock after the switch (I-5), so a waker that holds
//!   the lock always finds it parked or parking.
//! - **Values are marked shared outside the lock** (D-705): `send` marks
//!   the value before it locks, whether it is then enqueued, handed over,
//!   or given back because the channel is closed.
//! - **Order** (D-672): the buffer and both queues are FIFO, and a receive
//!   from a full buffer refills it from the first waiting sender.
//! - **Closing**: the `Sender` finalizer marks the channel closed for its
//!   receivers and wakes every waiting receiver, which gets `Err(Nil)`
//!   (the buffer is empty while receivers wait). The `Receiver` finalizer
//!   marks it closed for its senders, wakes every waiting sender with its
//!   own value back as `Err`, and releases the buffered values at once, on
//!   the dropping fiber (D-670). Finalizers never block, suspend, raise or
//!   run Cheby code (D-171, D-672).
//! - **Lock order**: the channel lock, then a waiter's fiber lock (its
//!   publication); no other lock is taken while it is held, no Cheby value
//!   is dropped or allocated under it, and nothing raises while it is
//!   held. A `select` (`fiber_ops::select`) locks the channels of its arms
//!   in address order, each once, then its fiber lock to publish, and may
//!   arm a timer under them (the timer heap's lock is a leaf).
//! - **Selectors** (D-206, D-704): a waiting `select` links one node per
//!   receive arm into the receivers' queues, all sharing one header
//!   (`sched::WaitNode::sharing`), so it counts as a receiver: a `send`
//!   hands its value to the first node whose shared header it wins, and
//!   returns `Ok(Nil)` once the select has so chosen that arm; a node
//!   whose header another arm won is skipped like a cancelled one, and the
//!   sender goes on as if it were not there. `receive` and `select` share
//!   the lock-level steps [`ChanInner::take_ready`],
//!   [`ChanInner::link_receiver`] and [`ChanInner::unlink_receiver`].
//! - **Cost**: O(1) per operation that does not wait (D-300), plus the
//!   marking of a sent value; a cancelled waiter unlinks in O(1).

use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::pin::pin;
use std::ptr::NonNull;
use std::sync::Arc;

use parking_lot::Mutex;

use super::cancel;
use super::{Owned, needs_scheduler, running};
use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::handles::{self, HandleKind, HandlePayload};
use crate::object::{STATIC_OK_NIL, cheby_rt_static_err_nil};
use crate::panic::fatal;
use crate::rc;
use crate::sched::{
    AfterSwitch, FiberRef, Unlock, WaitNode, WaitOp, WaitQueue, WaitState, begin_park, cancel_park,
    park, wake,
};
use crate::unwind::guard::guarded;
use crate::unwind::raise::raise_cancel;
use crate::values;

/// A fiber waiting on a channel: a wait node whose payload is the value
/// cell, holding a sender's value, which the claimer takes, or the value
/// handed to a receiver; one reference, shared. Only the node's waker (the
/// winner of its swap) or its own fiber touches the cell.
pub(super) type Waiter = WaitNode<UnsafeCell<Word>>;

/// A channel (architecture §7.2).
///
/// Aligned to 128 bytes (D-826, C2): the lock and the
/// state it guards sit on cache lines of their own, apart from the `Arc`'s
/// counts before them and from whatever the allocator puts next, so
/// workers contending for the lock do not also bounce the lines of
/// unrelated data. 128 bytes is the line pair Apple's and recent x86
/// cores prefetch together.
#[derive(Debug)]
#[repr(align(128))]
pub(crate) struct Chan {
    inner: Mutex<ChanInner>,
}

/// What a receive finds ready under the channel lock
/// ([`ChanInner::take_ready`]).
#[derive(Debug)]
pub(super) enum Ready {
    /// A value, one reference now the receiver's, and the waiting sender
    /// the take released, if any: the receiver wakes it once it has
    /// released every lock ([`wake_settled`]).
    Value(Word, Option<FiberRef>),
    /// The channel is empty and its `Sender` is gone: `Err(Nil)` (D-180).
    Closed,
}

/// The part of a channel under its lock.
#[derive(Debug)]
pub(super) struct ChanInner {
    /// The buffered values, oldest first: each one reference, shared.
    buf: VecDeque<Word>,
    /// How many values the buffer holds at most; 0 is a synchronous
    /// handoff.
    cap: usize,
    /// Whether the `Sender` handle is alive.
    senders: bool,
    /// Whether the `Receiver` handle is alive.
    receivers: bool,
    /// Receivers waiting for a value.
    recvq: WaitQueue<UnsafeCell<Word>>,
    /// Senders waiting with a value.
    sendq: WaitQueue<UnsafeCell<Word>>,
}

// SAFETY: the only fields that are not `Send` are the queues' pointers to
// waiting fibers' nodes. They are used only under the channel lock, while
// the node's fiber is parked on it or holds the lock itself, on whichever
// thread holds the lock; the node itself is designed to be reached from
// other threads (an atomic state, values handed over by the swap's winner
// only).
unsafe impl Send for ChanInner {}

impl Chan {
    /// An open channel of capacity `cap`.
    fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(ChanInner {
                buf: VecDeque::new(),
                cap,
                senders: true,
                receivers: true,
                recvq: WaitQueue::default(),
                sendq: WaitQueue::default(),
            }),
        }
    }

    /// How many values are buffered and how many senders and receivers
    /// wait.
    #[cfg(test)]
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let inner = self.inner.lock();
        (inner.buf.len(), inner.sendq.len(), inner.recvq.len())
    }

    /// Takes the channel's lock (module documentation, "Lock order").
    pub(super) fn lock(&self) -> parking_lot::MutexGuard<'_, ChanInner> {
        self.inner.lock()
    }
}

impl ChanInner {
    /// The receive side's non-waiting step, shared by `receive` and
    /// `select`: the oldest buffered value, refilling the buffer from the
    /// first waiting sender (D-672); else a waiting sender's value
    /// (capacity 0, or a buffer that was empty); else `Closed` once the
    /// `Sender` is gone; else nothing is ready. A woken sender is returned
    /// for the caller to wake after releasing its locks.
    pub(super) fn take_ready(&mut self) -> Option<Ready> {
        if let Some(value) = self.buf.pop_front() {
            // A full buffer takes the first waiting sender's value.
            let woken = self.sendq.pop_settled(WaitState::Claimed).map(|node| {
                // SAFETY: won under the lock.
                let waiter = unsafe { won(node) };
                // SAFETY: as above: only this caller touches the cell.
                self.buf.push_back(unsafe { waiter.payload().get().read() });
                waiter.header().fiber()
            });
            return Some(Ready::Value(value, woken));
        }
        if let Some(node) = self.sendq.pop_settled(WaitState::Claimed) {
            // SAFETY: won under the lock.
            let waiter = unsafe { won(node) };
            // SAFETY: as above.
            let held = unsafe { waiter.payload().get().read() };
            return Some(Ready::Value(held, Some(waiter.header().fiber())));
        }
        (!self.senders).then_some(Ready::Closed)
    }

    /// Whether [`ChanInner::take_ready`] would find something, changing
    /// nothing: a buffered value, a waiting sender, or a closed and empty
    /// channel. A `select` inside a case of a property reads its ready arms
    /// with it before it chooses one (`fiber_ops::select`, D-2044).
    pub(super) fn is_ready(&self) -> bool {
        !self.buf.is_empty() || self.sendq.has_waiting() || !self.senders
    }

    /// Links a receiving node at the end of the receivers' queue: a
    /// `receive`'s own node, or one arm's node of a `select`.
    ///
    /// # Safety
    ///
    /// As for `WaitQueue::push_back`: `node` is pinned and unlinked, its
    /// fiber is about to park with this channel's lock, and it does not
    /// leave the node's frame (or drop the node) before
    /// [`ChanInner::unlink_receiver`] has run under this lock.
    pub(super) unsafe fn link_receiver(&mut self, node: NonNull<Waiter>) {
        // SAFETY: forwarded from the caller.
        unsafe { self.recvq.push_back(node) };
    }

    /// Unlinks the caller's receiving node if a waker has not already.
    ///
    /// # Safety
    ///
    /// As for `WaitQueue::remove`: `node` is the caller's own live node,
    /// linked only into this channel's receivers' queue.
    pub(super) unsafe fn unlink_receiver(&mut self, node: NonNull<Waiter>) {
        // SAFETY: forwarded from the caller.
        unsafe { self.recvq.remove(node) };
    }
}

/// Wakes the sender a [`ChanInner::take_ready`] released, after every lock
/// is released.
pub(super) fn wake_released(woken: Option<FiberRef>) {
    if let Some(fiber) = woken {
        wake_settled(fiber, true);
    }
}

impl Drop for ChanInner {
    fn drop(&mut self) {
        // The `Receiver` finalizer empties the buffer, both handles hold the
        // channel, and a waiter unlinks its node before it leaves, so
        // nothing is buffered or waiting when the last of them goes.
        if !self.buf.is_empty() || !self.recvq.is_empty() || !self.sendq.is_empty() {
            fatal(format_args!("a channel was freed with values or waiters"));
        }
    }
}

/// The waiter of a node the caller won with `WaitQueue::pop_settled`.
///
/// # Safety
///
/// The caller holds the channel lock and won `node`'s swap: the node is
/// live until its fiber runs again, which needs the wake that follows, and
/// only the caller touches its value cell meanwhile.
unsafe fn won<'a>(node: NonNull<Waiter>) -> &'a Waiter {
    // SAFETY: forwarded from the caller.
    unsafe { node.as_ref() }
}

/// Wakes the fiber of a node the caller won and settled, once, after
/// releasing the channel lock; `from_running` when the caller is a running
/// fiber that hands the value over directly. The caller touches the node
/// no more: the fiber may leave the node's frame as soon as it runs.
fn wake_settled(fiber: FiberRef, from_running: bool) {
    // SAFETY: the fiber's node was linked under the channel lock and the
    // caller won its swap, so the fiber is parked or parking on it and
    // nothing else wakes it: it is not retired.
    unsafe { wake(fiber, from_running) };
}

/// The payload of a `Sender` handle (kind 40).
#[derive(Debug)]
pub(crate) struct SenderEnd(pub(crate) Arc<Chan>);

/// The payload of a `Receiver` handle (kind 41).
#[derive(Debug)]
pub(crate) struct ReceiverEnd(pub(crate) Arc<Chan>);

impl HandlePayload for SenderEnd {
    /// The last `Sender` is gone (D-054): the channel is closed for its
    /// receivers, and every waiting receiver wakes to `Err(Nil)`; one that
    /// is being cancelled is skipped and unwinds.
    fn finalize(self, _release: &mut dyn FnMut(Word)) {
        let mut woken = Vec::new();
        {
            let mut inner = self.0.inner.lock();
            inner.senders = false;
            while let Some(node) = inner.recvq.pop_settled(WaitState::Closed) {
                // SAFETY: won under the lock.
                woken.push(unsafe { won(node) }.header().fiber());
            }
        }
        for fiber in woken {
            wake_settled(fiber, false);
        }
    }
}

impl HandlePayload for ReceiverEnd {
    /// The last `Receiver` is gone (D-054, D-670): the channel is closed
    /// for its senders, every waiting sender wakes to get its value back
    /// (one that is being cancelled is skipped and releases its value as it
    /// unwinds), and the buffered values are released now, on this thread,
    /// which a `@blocking` call's release may leave with no fiber current
    /// (D-1311).
    fn finalize(self, release: &mut dyn FnMut(Word)) {
        let mut woken = Vec::new();
        let buffered = {
            let mut inner = self.0.inner.lock();
            inner.receivers = false;
            while let Some(node) = inner.sendq.pop_settled(WaitState::Closed) {
                // SAFETY: won under the lock; the sender keeps its value,
                // which it gets back.
                woken.push(unsafe { won(node) }.header().fiber());
            }
            std::mem::take(&mut inner.buf)
        };
        for fiber in woken {
            wake_settled(fiber, false);
        }
        for value in buffered {
            release(value);
        }
    }
}

/// Whether the channel of `receiver`, a live `Receiver` handle (kind 41),
/// has a wait node linked in either of its queues, read under the
/// channel lock. A diagnostic for tests, never part of a program's
/// behavior: the REPL's check that a teardown unlinked the node of a
/// cancelled fiber parked on a channel that a session value still
/// reaches (D-712, D-831).
///
/// # Safety
///
/// `receiver` is a live `Receiver` handle; the caller holds a reference to
/// it for the call.
#[doc(hidden)]
#[must_use]
pub(crate) unsafe fn channel_has_waiters(receiver: Word) -> bool {
    // SAFETY: forwarded from the caller.
    let end = unsafe { handles::payload::<ReceiverEnd>(receiver, HandleKind::Receiver) };
    let inner = end.0.lock();
    !inner.recvq.is_empty() || !inner.sendq.is_empty()
}

/// `channel::new`: the two ends of a new channel that buffers up to
/// `capacity` values; a negative capacity counts as 0 (D-298, D-672). The
/// buffer grows with the values it holds, not with `capacity`.
///
/// # Safety
///
/// `ctx` is the running fiber's context.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_new(ctx: *mut ExecCtx, capacity: i64) -> Word {
    guarded(Some(ctx), || {
        let cap = usize::try_from(capacity.max(0)).unwrap_or(usize::MAX);
        let chan = Arc::new(Chan::new(cap));
        // SAFETY: `ctx` is the running fiber's; fresh handles, owned here
        // until the tuple takes them.
        let (sender, receiver) = unsafe {
            let sender = Owned::new(handles::new_handle(
                ctx,
                HandleKind::Sender,
                SenderEnd(Arc::clone(&chan)),
            ));
            let receiver = Owned::new(handles::new_handle(
                ctx,
                HandleKind::Receiver,
                ReceiverEnd(chan),
            ));
            (sender, receiver)
        };
        let pair = values::tuple(&[sender.word(), receiver.word()]);
        // The tuple owns them now.
        let _ = (sender.into_word(), receiver.into_word());
        pair
    })
}

/// `channel::send`: puts `value` into the channel (D-054, D-672). Inside a
/// case of a property it checks `sender` and decides first
/// ([`super::decision_point`], D-2041, D-2043, D-2055). Returns
/// `Ok(Nil)` once it is enqueued or handed to a waiting receiver; while the
/// buffer is full, or for capacity 0 while nobody takes it, the fiber
/// waits. `Err(value)` when every `Receiver` is gone, before the call or
/// while it waited. The value is marked shared first (D-705). A fiber that
/// is being cancelled unwinds instead of waiting, or when the cancellation
/// reaches it while it waits, and its value is not enqueued (D-670); so
/// does one woken by the receivers' end while a scope on its chain has
/// failed or is being cancelled (`cancel::check_chain`).
///
/// # Safety
///
/// `ctx` is the running fiber's context, `sender` a live `Sender` handle
/// and `value` a live value of the channel's type, both borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_send(
    ctx: *mut ExecCtx,
    sender: Word,
    value: Word,
) -> Word {
    // SAFETY: forwarded from the caller.
    guarded(Some(ctx), || unsafe {
        send(ctx, sender, value, "channel::send")
    })
}

/// `channel::sys_send_for`, package-visible: [`cheby_channel_send`], whose
/// decision a world line of a case of a property names for the function of
/// code `caller` ([`crate::log::named`]), never `channel::send`: codes 1 to
/// 16 name a log function, with which `std::log` sends a record to the
/// logger of `log::capture`, so the line reads `log::info` (D-2091,
/// D-2083), and 17 names `log::capture`, which sends its end mark through it
/// (D-2093). Every other code names `channel::send`.
///
/// # Safety
///
/// As for [`cheby_channel_send`].
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_sys_send_for(
    ctx: *mut ExecCtx,
    sender: Word,
    value: Word,
    caller: i64,
) -> Word {
    guarded(Some(ctx), || {
        let name = crate::log::named(caller, "channel::send");
        // SAFETY: forwarded from the caller.
        unsafe { send(ctx, sender, value, name) }
    })
}

/// The body of [`cheby_channel_send`] and [`cheby_channel_sys_send_for`],
/// whose decision a world line names `name`.
///
/// # Safety
///
/// As for [`cheby_channel_send`].
unsafe fn send(ctx: *mut ExecCtx, sender: Word, value: Word, name: &'static str) -> Word {
    // SAFETY: forwarded from the caller.
    let me = unsafe { running(ctx) };
    // SAFETY: `ctx` is `me`'s and `sender` a live `Sender`, borrowed.
    unsafe { super::decision_point(ctx, me, Some((sender, HandleKind::Sender)), name) };
    // SAFETY: a live `Sender` handle, borrowed by the caller for the whole
    // call (D-187). D-826: the paths that do not park use
    // the channel through this borrow, with no `Arc` clone (C1); the path
    // that parks takes its own reference first (`keep` below), so nothing
    // only the handle keeps alive is used across the park.
    let end = unsafe { handles::payload::<SenderEnd>(sender, HandleKind::Sender) };
    let chan: &Chan = &end.0;
    // SAFETY: a live value, borrowed; every object it reaches with a
    // positive count is confined to this fiber (I-1). The reference taken
    // is the channel's once the value is enqueued or handed over.
    let value = unsafe {
        rc::mark_shared(value);
        rc::dup(value);
        Owned::new(value)
    };
    let mut inner = chan.inner.lock();
    if !inner.receivers {
        drop(inner);
        return give_back(value.into_word());
    }
    if let Some(node) = inner.recvq.pop_settled(WaitState::Claimed) {
        // SAFETY: won under the lock.
        let waiter = unsafe { won(node) };
        // SAFETY: as above: only this caller touches the cell.
        unsafe { waiter.payload().get().write(value.into_word()) };
        let fiber = waiter.header().fiber();
        drop(inner);
        wake_settled(fiber, true);
        return STATIC_OK_NIL.word();
    }
    if inner.buf.len() < inner.cap {
        inner.buf.push_back(value.into_word());
        return STATIC_OK_NIL.word();
    }
    if me.sched.runtime().is_none() {
        drop(inner);
        drop(value);
        needs_scheduler("channel::send");
    }
    // The channel's own reference for the park: the lock the worker
    // releases after the switch, and the lock taken again after it, lie in
    // the allocation `keep` holds, whatever happens to the handle.
    let keep = Arc::clone(&end.0);
    // The wait site (D-856, D-858), copied from the published frame now,
    // before the park; cleared on every way out of the wait below.
    me.sched.note_wait(WaitOp::Send, me.wait_frame());
    begin_park(me);
    let node = pin!(Waiter::new(me, UnsafeCell::new(value.into_word())));
    let link = NonNull::from(&*node);
    // SAFETY: the node is pinned on this fiber's stack, which never moves,
    // and stays there until it is unlinked under the channel lock: by a
    // waker, or below by this fiber; the fiber parks with the lock held
    // here.
    unsafe { inner.sendq.push_back(link) };
    // SAFETY: the node lives until after `unpublish` below.
    if unsafe { cancel::publish(me, node.header()) }.is_err() {
        // Cancelled before it waits: no waker has seen the node.
        // SAFETY: this fiber's own node, linked into `sendq` under the lock
        // it holds.
        unsafe { inner.sendq.remove(link) };
        drop(inner);
        cancel_park(me);
        me.sched.clear_wait();
        // SAFETY: nobody else saw the node: the value is still the
        // sender's, released here as the cancellation unwinds (D-670).
        drop(unsafe { Owned::new(node.payload().get().read()) });
        raise_cancel(Some(ctx));
    }
    park(me, AfterSwitch::Park(Some(Unlock::new(inner))));
    me.sched.clear_wait();
    cancel::unpublish(me);
    match node.header().state() {
        WaitState::Claimed => STATIC_OK_NIL.word(),
        WaitState::Closed => {
            // SAFETY: the waker settled the node and woke this fiber; the
            // value in it is still the sender's.
            let value = unsafe { Owned::new(node.payload().get().read()) };
            // (D-769) The close may come from the
            // unwinding of a fiber that a cancellation of this fiber's
            // enclosing scope reached first (`cancel::check_chain`, review
            // finding CONC-W2-1): then this fiber is being cancelled too,
            // and the value is released as it unwinds (D-670).
            if cancel::check_chain(me, me.conc.responsible_scope().as_ref()).is_err() {
                drop(value);
                raise_cancel(Some(ctx));
            }
            give_back(value.into_word())
        }
        WaitState::Cancelled => {
            // SAFETY: this fiber's own node, which a waker may have
            // unlinked already; the lock is released at the end of the
            // statement.
            unsafe { keep.inner.lock().sendq.remove(link) };
            // SAFETY: the walk won the node, so no waker took the value:
            // it is still the sender's, not enqueued, and released here as
            // the cancellation unwinds (D-670).
            drop(unsafe { Owned::new(node.payload().get().read()) });
            raise_cancel(Some(ctx))
        }
        WaitState::Waiting => fatal(format_args!("a sender woke while still waiting")),
    }
}

/// `Err(value)` for a send whose receivers are gone, consuming the
/// reference to `value`, also when the allocation raises.
fn give_back(value: Word) -> Word {
    // SAFETY: the caller's reference, given up here.
    let value = unsafe { Owned::new(value) };
    let result = values::err(value.word());
    let _ = value.into_word();
    result
}

/// `channel::receive`: takes the next value from the channel and returns
/// it in `Ok` (D-054, D-672). Inside a case of a property it checks
/// `receiver` and decides first ([`super::decision_point`]). While the
/// channel is empty and its `Sender` is alive, the fiber waits.
/// `Err(Nil)` once the channel is empty and its `Sender` is gone. A fiber
/// that is being cancelled unwinds instead of waiting, or when the
/// cancellation reaches it while it waits, and takes
/// nothing (D-670); so does one woken by the senders' end while a scope on
/// its chain has failed or is being cancelled (`cancel::check_chain`).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `receiver` a live `Receiver`
/// handle, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_receive(ctx: *mut ExecCtx, receiver: Word) -> Word {
    // SAFETY: forwarded from the caller.
    guarded(Some(ctx), || unsafe {
        receive(ctx, receiver, "channel::receive")
    })
}

/// `channel::sys_receive_for`, package-visible: [`cheby_channel_receive`],
/// whose decision a world line of a case of a property names for the
/// function of code `caller` ([`crate::log::named`]), never
/// `channel::receive`: 17 names `log::capture`, which reads its records back
/// through it (D-2093), and codes 1 to 16 name a log function, as for
/// [`cheby_channel_sys_send_for`] (D-2091). Every other code names
/// `channel::receive`.
///
/// # Safety
///
/// As for [`cheby_channel_receive`].
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_sys_receive_for(
    ctx: *mut ExecCtx,
    receiver: Word,
    caller: i64,
) -> Word {
    guarded(Some(ctx), || {
        let name = crate::log::named(caller, "channel::receive");
        // SAFETY: forwarded from the caller.
        unsafe { receive(ctx, receiver, name) }
    })
}

/// The body of [`cheby_channel_receive`] and
/// [`cheby_channel_sys_receive_for`], whose decision a world line names
/// `name`.
///
/// # Safety
///
/// As for [`cheby_channel_receive`].
unsafe fn receive(ctx: *mut ExecCtx, receiver: Word, name: &'static str) -> Word {
    // SAFETY: forwarded from the caller.
    let me = unsafe { running(ctx) };
    // SAFETY: `ctx` is `me`'s and `receiver` a live `Receiver`, borrowed.
    unsafe {
        super::decision_point(ctx, me, Some((receiver, HandleKind::Receiver)), name);
    };
    // SAFETY: a live `Receiver` handle, borrowed by the caller for the
    // whole call (D-187); borrowed without a clone, and cloned only on the
    // path that parks, as in `send` (D-826).
    let end = unsafe { handles::payload::<ReceiverEnd>(receiver, HandleKind::Receiver) };
    let chan: &Chan = &end.0;
    let mut inner = chan.lock();
    match inner.take_ready() {
        Some(Ready::Value(value, woken)) => {
            drop(inner);
            wake_released(woken);
            return ok(value);
        }
        Some(Ready::Closed) => return cheby_rt_static_err_nil.word(),
        None => {}
    }
    if me.sched.runtime().is_none() {
        drop(inner);
        needs_scheduler("channel::receive");
    }
    // The channel's own reference for the park, as in `send`.
    let keep = Arc::clone(&end.0);
    // The wait site, as in `send`.
    me.sched.note_wait(WaitOp::Receive, me.wait_frame());
    begin_park(me);
    let node = pin!(Waiter::new(me, UnsafeCell::new(0)));
    let link = NonNull::from(&*node);
    // SAFETY: as in `send`.
    unsafe { inner.link_receiver(link) };
    // SAFETY: the node lives until after `unpublish` below.
    if unsafe { cancel::publish(me, node.header()) }.is_err() {
        // SAFETY: as in `send`.
        unsafe { inner.unlink_receiver(link) };
        drop(inner);
        cancel_park(me);
        me.sched.clear_wait();
        raise_cancel(Some(ctx));
    }
    park(me, AfterSwitch::Park(Some(Unlock::new(inner))));
    me.sched.clear_wait();
    cancel::unpublish(me);
    match node.header().state() {
        // SAFETY: the waker stored the value after winning the node and
        // before waking this fiber, which orders the store before this
        // read (`WaitHeader::state`).
        WaitState::Claimed => ok(unsafe { node.payload().get().read() }),
        // (D-769), as in `send`: a waiter woken by a close while it is
        // being cancelled unwinds and takes nothing (D-667, D-670).
        WaitState::Closed => {
            if cancel::check_chain(me, me.conc.responsible_scope().as_ref()).is_err() {
                raise_cancel(Some(ctx));
            }
            cheby_rt_static_err_nil.word()
        }
        WaitState::Cancelled => {
            // SAFETY: as in `send`. The walk won the node, so no value was
            // handed to it: the receive takes nothing (D-670).
            unsafe { keep.lock().unlink_receiver(link) };
            raise_cancel(Some(ctx))
        }
        WaitState::Waiting => fatal(format_args!("a receiver woke while still waiting")),
    }
}

/// `Ok(value)`, consuming the reference to `value`, also when the
/// allocation raises.
fn ok(value: Word) -> Word {
    // SAFETY: the caller's reference, given up here.
    let value = unsafe { Owned::new(value) };
    let result = values::ok(value.word());
    let _ = value.into_word();
    result
}

/// `Some(result)`, consuming the reference to `result`, also when the
/// allocation raises.
fn some(result: Word) -> Word {
    // SAFETY: the caller's reference, given up here.
    let result = unsafe { Owned::new(result) };
    let option = values::some(result.word());
    let _ = result.into_word();
    option
}

/// What `sys_send_now` returns (D-1099): the value was enqueued or handed
/// to a waiting receiver or selector.
pub(crate) const SENT: i64 = 0;
/// What `sys_send_now` returns: the buffer had no room, or, for capacity 0,
/// nobody was waiting.
pub(crate) const FULL: i64 = 1;
/// What `sys_send_now` returns: every `Receiver` is gone.
pub(crate) const CLOSED: i64 = 2;

/// `channel::sys_send_now`, private, which `channel::send_now` calls
/// (D-1099): `send` without the wait. It returns [`CLOSED`] when every
/// `Receiver` is gone, which it checks first, [`SENT`] when it hands
/// `value` to the first waiting receiver or selector whose node it wins, as
/// `send` does (D-206), or enqueues it in a buffer with room, and [`FULL`]
/// otherwise. On capacity 0 it succeeds only by winning a waiter, and it
/// never waits for a selector's choice. Inside a case of a property it
/// checks `sender` and decides first ([`super::decision_point`]), and so
/// may raise a cancellation (D-2041). `value` is borrowed: the channel
/// takes a reference of its own when it is sent, and `send_now` gives the
/// caller's back in `Full` or `Closed` otherwise. It is marked shared before
/// the lock, as `send` marks it (D-705), whether it is then sent or not. It
/// never parks, so it needs no scheduler (D-692).
///
/// # Safety
///
/// `ctx` is the running fiber's context, `sender` a live `Sender` handle and
/// `value` a live value, both borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_sys_send_now(
    ctx: *mut ExecCtx,
    sender: Word,
    value: Word,
) -> i64 {
    // SAFETY: forwarded from the caller.
    guarded(Some(ctx), || unsafe { send_now(ctx, sender, value) })
}

/// The body of [`cheby_channel_sys_send_now`].
///
/// # Safety
///
/// As for [`cheby_channel_sys_send_now`].
unsafe fn send_now(ctx: *mut ExecCtx, sender: Word, value: Word) -> i64 {
    // SAFETY: forwarded from the caller.
    let me = unsafe { running(ctx) };
    // SAFETY: `ctx` is `me`'s and `sender` a live `Sender`, borrowed.
    unsafe {
        super::decision_point(
            ctx,
            me,
            Some((sender, HandleKind::Sender)),
            "channel::send_now",
        );
    };
    // SAFETY: a live `Sender` handle, borrowed by the caller for the whole
    // call (D-187); nothing here parks, so the borrow is enough (D-826).
    let end = unsafe { handles::payload::<SenderEnd>(sender, HandleKind::Sender) };
    let chan: &Chan = &end.0;
    // SAFETY: as in `send`: the reference taken is the channel's once the
    // value is enqueued or handed over, and released below otherwise.
    let value = unsafe {
        rc::mark_shared(value);
        rc::dup(value);
        Owned::new(value)
    };
    let mut inner = chan.inner.lock();
    if !inner.receivers {
        drop(inner);
        drop(value);
        return CLOSED;
    }
    if let Some(node) = inner.recvq.pop_settled(WaitState::Claimed) {
        // SAFETY: won under the lock.
        let waiter = unsafe { won(node) };
        // SAFETY: as above: only this caller touches the cell.
        unsafe { waiter.payload().get().write(value.into_word()) };
        let fiber = waiter.header().fiber();
        drop(inner);
        wake_settled(fiber, true);
        return SENT;
    }
    if inner.buf.len() < inner.cap {
        inner.buf.push_back(value.into_word());
        return SENT;
    }
    drop(inner);
    drop(value);
    FULL
}

/// `channel::sys_receive_now`, private, which `channel::receive_now` calls
/// (D-1099): `receive` without the wait. `Some` of what `receive` would
/// return when it would not wait, from the same step
/// ([`ChanInner::take_ready`]): `Some(Ok(value))` for the next value, from
/// the buffer or from a sender waiting on a capacity-0 channel, which it
/// wakes, and `Some(Err(Nil))` for a closed and empty channel; `None` when
/// the channel is empty and its `Sender` is alive. It never parks, so it
/// needs no scheduler (D-692). Inside a case of a property it checks
/// `receiver` and decides first ([`super::decision_point`]).
///
/// # Safety
///
/// `ctx` is the running fiber's context and `receiver` a live `Receiver`
/// handle, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_channel_sys_receive_now(
    ctx: *mut ExecCtx,
    receiver: Word,
) -> Word {
    guarded(Some(ctx), || {
        // SAFETY: forwarded from the caller.
        let me = unsafe { running(ctx) };
        // SAFETY: `ctx` is `me`'s and `receiver` a live `Receiver`.
        unsafe {
            super::decision_point(
                ctx,
                me,
                Some((receiver, HandleKind::Receiver)),
                "channel::receive_now",
            );
        };
        // SAFETY: a live `Receiver` handle, borrowed by the caller for the
        // whole call (D-187); nothing here parks.
        let end = unsafe { handles::payload::<ReceiverEnd>(receiver, HandleKind::Receiver) };
        let mut inner = end.0.lock();
        match inner.take_ready() {
            Some(Ready::Value(value, woken)) => {
                drop(inner);
                wake_released(woken);
                some(ok(value))
            }
            Some(Ready::Closed) => {
                drop(inner);
                values::some(cheby_rt_static_err_nil.word())
            }
            None => values::none(),
        }
    })
}

#[cfg(test)]
mod tests {
    //! The channel's own reference on the path that parks
    //! (D-826) and the test-only wait-node reader.

    use super::super::tests::{
        channel, close, drop_word, dup, int, op, open, receive, run, send, spawn, wait_for_waiters,
    };
    use super::*;

    /// C2: the channel's lock and state start a 128-byte line of their own
    /// and fit in it.
    #[test]
    fn fiber_ops_channel_lock_has_its_own_lines() {
        assert_eq!(align_of::<Chan>(), 128);
        assert!(size_of::<Mutex<ChanInner>>() <= 128);
        let chan = Arc::new(Chan::new(4));
        assert_eq!((&raw const chan.inner).addr() % 128, 0);
    }

    /// The number of references to the channel of `tx`, a live `Sender`.
    fn references(tx: Word) -> usize {
        // SAFETY: a live `Sender`, borrowed.
        Arc::strong_count(&unsafe { handles::payload::<SenderEnd>(tx, HandleKind::Sender) }.0)
    }

    /// C1: a send or receive that does not park takes no reference to the
    /// channel; one that parks holds its own until it returns.
    #[test]
    #[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
    fn fiber_ops_channel_a_parked_send_holds_its_own_reference() {
        run(2, |me| {
            let (tx, rx) = channel(me, 1);
            assert_eq!(references(tx), 2, "the two handles");
            // Fills the buffer without parking.
            assert!(send(me, tx, values::int_word(1)).is_ok());
            assert_eq!(references(tx), 2);
            let scope = open(me);
            // A second send parks on the full buffer.
            // The closure takes over the reference it captures.
            let fiber = spawn(
                me,
                scope,
                &[values::int_word(op::SEND), dup(tx), values::int_word(2)],
            );
            drop_word(fiber);
            wait_for_waiters(me, tx, 1, 0);
            assert_eq!(references(tx), 3, "the parked sender's own");
            // SAFETY: a live `Receiver`, borrowed.
            assert!(unsafe { channel_has_waiters(rx) });
            assert_eq!(receive(me, rx).map(int), Ok(1));
            assert_eq!(receive(me, rx).map(int), Ok(2));
            assert!(close(me, scope));
            assert_eq!(references(tx), 2, "given back when the send returned");
            // SAFETY: as above.
            assert!(!unsafe { channel_has_waiters(rx) });
            drop_word(tx);
            drop_word(rx);
            0
        });
    }

    /// The test-only reader (L2's, D-712, D-831) sees a
    /// parked receiver, and nothing once it is gone.
    #[test]
    #[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
    fn fiber_ops_channel_has_waiters_sees_a_parked_receiver() {
        run(2, |me| {
            let (tx, rx) = channel(me, 0);
            // SAFETY: a live `Receiver`, borrowed (every call below).
            assert!(!unsafe { channel_has_waiters(rx) });
            let scope = open(me);
            let fiber = spawn(me, scope, &[values::int_word(op::RECEIVE), dup(rx)]);
            wait_for_waiters(me, tx, 0, 1);
            // SAFETY: as above.
            assert!(unsafe { channel_has_waiters(rx) });
            assert_eq!(references(tx), 3, "the parked receiver's own");
            assert!(send(me, tx, values::int_word(7)).is_ok());
            assert!(close(me, scope));
            // SAFETY: as above.
            assert!(!unsafe { channel_has_waiters(rx) });
            assert_eq!(references(tx), 2);
            drop_word(fiber);
            drop_word(tx);
            drop_word(rx);
            0
        });
    }
}
