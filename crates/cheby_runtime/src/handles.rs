//! The handle kinds of `std::channel`, `std::fiber` and `std::selector`
//! (D-647, D-703): `Sender`, `Receiver`, `Fiber`, `Scope` and `Selector`
//! values are the runtime kinds 40 to 44 ([`abi::layout`]); `std::file`'s
//! `File` is 45 and `std::net`'s `Listener` and `Connection` are 46 and 47
//! (D-982), handles with a payload as 40 to 43 are, whose finalizers close
//! their files (`file.rs`) and sockets (`net.rs`). `std::context`'s
//! `Context` is 48 (D-1566, D-1583). `std::process`'s `Child`, `Reader`
//! and `Writer` are 49 to 51 (D-1919), handles with a payload whose
//! finalizers kill a child still running and close its pipes
//! (`process.rs`). `std::digest`'s `Hasher` is 52 (D-2133), whose payload
//! holds a hash's state and owns no Cheby word (`digest.rs`). The cell of a
//! remembered element of `std::seq` is 53 (D-3285), whose payload owns the
//! element's state (`seq.rs`).
//!
//! They are handles: `==` and hashing stop on them with the catchable
//! panic of a function value, and their debug text is `<Sender>`,
//! `<Receiver>`, `<Fiber>`, `<Scope>`, `<Selector>`, `<Context>`, `<Child>`,
//! `<Reader>`, `<Writer>`, `<Hasher>` or `<Seq>`, exactly
//! as for a value of an external type (D-233, D-590), through the kinds'
//! `handle` flag ([`CustomKind::handle`]).
//!
//! (D-750) The objects of kinds 40 to 43, 45 to 47 and 49 to 53 are 24
//! bytes: the header, a pointer to the boxed Rust payload
//! ([`HandlePayload`], boxed with its stamp as [`Stamped`]), and a pointer
//! to the payload's vtable. The payload is shared by every copy of the
//! value (copies share the object), so it is `Send + Sync`. When the last
//! reference goes, the kind's finalizer moves the payload out of its box,
//! frees the box and hands the payload to [`HandlePayload::finalize`],
//! once, from the free worklist (D-703): it gives the Cheby words the
//! payload owns to `release`, which feeds the worklist, and must never
//! block, suspend, raise or run Cheby code, or depend on a current fiber
//! (D-1311). The selector node (44) is the header and five uniform words,
//! all visited as children, so freeing, freezing and shared marking see
//! them; it has no finalizer (architecture.md §7.3: one arm and the
//! previous node).
//!
//! # Captured contexts
//!
//! A `Context` (48) is 32 bytes and immutable once [`new_context`] made it
//! (D-1566, D-1574): the header, the bindings map word at 8 (0 for the
//! empty context, or a map root the object owns), a raw word at 16 that is
//! 1 when a seeded stream is held and 0 otherwise, and the stream's raw
//! state at 24. Only the map word is visited as a child, so freeing and
//! shared marking reach the map and its values, and a context sent on a
//! channel shares them (D-072). It has no finalizer. [`context_parts`]
//! reads it back.
//!
//! # Selector nodes
//!
//! A `Selector` is a persistent list of nodes (D-695), newest arm first,
//! each node made by [`new_selector_node`] and owning its five words:
//!
//! | Word | Receive arm (tag 0)     | Timer arm (tag 1)       | Empty selector (tag 2) |
//! | ---- | ----------------------- | ----------------------- | ---------------------- |
//! | 0    | the previous node       | the previous node       | `Int` 0                |
//! | 1    | `Int` 0                 | `Int` 1                 | `Int` 2                |
//! | 2    | the `Receiver`          | the span's seconds      | the stamp, an `Int`    |
//! | 3    | `Int` 0                 | the span's nanoseconds  | `Int` 0                |
//! | 4    | the apply closure       | the apply closure       | `Int` 0                |
//!
//! Every list ends with an empty node (tag 2), which `selector::new`
//! returns: an empty selector is a real kind-44 object, so it prints as
//! `<Selector>` (selector.md). Integers are uniform `Int` words (tagged, or
//! boxed outside 63 bits). The kernels of `fiber_ops::select` read the
//! words.
//!
//! # Stamps
//!
//! Every handle with a payload remembers the case of the property that
//! made it (D-1840, D-2055): its payload is boxed as [`Stamped`], whose
//! first word is the creating fiber's case word (D-2038), 0 outside every
//! case, or [`STAMP_ANY`] for a standard stream's `File`, which crosses
//! a case's boundary in both directions. The object stays 24 bytes
//! (D-750). An empty selector node holds its stamp in word 2, as an
//! `Int`, so a selector carries the case of its base, whatever case its
//! arms were added in. [`payload_in`] and the `check_` functions refuse a
//! handle from outside the running case with the panic `a <kind> from
//! outside the case was used inside it`, located at the user's call
//! (D-2032). Nothing is checked on a fiber outside every case, so a stamp
//! seen there is never an error, and a release or a finalizer never
//! checks (D-2055).
//!
//! The kinds are registered once per process, from the layout table's
//! builtin initialization ([`register`]), before any object exists.

use std::any::TypeId;
use std::marker::PhantomData;
use std::sync::Once;

use crate::abi::{self, LayoutId, PanicKind, Word, layout as ids};
use crate::alloc;
use crate::backtrace::{self, Start};
use crate::ctx::ExecCtx;
use crate::layout::{self, CustomKind, LayoutInfo};
use crate::locate::{self, Location};
use crate::object::{self, scan_and_layout, word_to_ptr};
use crate::panic::{PanicReport, UNKNOWN_LOCATION, fatal};

/// The Rust state behind a `Sender`, `Receiver`, `Fiber` or `Scope` handle
/// (kinds 40 to 43), a `File`, `Listener` or `Connection` (45 to 47), or a
/// `Child`, `Reader` or `Writer` (49 to 51), a `Hasher` (52) or a cell of `std::seq` (53), owned by the
/// handle object and shared by every copy of the value.
pub(crate) trait HandlePayload: Sized + Send + Sync + 'static {
    /// Runs once, with the payload moved out of its box, which is freed
    /// already (the box holds the stamp beside it, [`Stamped`]), when the
    /// last reference to the handle goes away, on the fiber that released
    /// it (D-171, D-703), or, when a package's `@blocking` call released
    /// it, at once on the thread that acts for the call's fiber, with no
    /// fiber current (D-1311). Gives every Cheby word the payload owns to
    /// `release`, which frees it through the free worklist when that was its
    /// last reference. Never blocks, suspends, raises or runs Cheby code,
    /// and needs no current fiber; it may take a runtime lock for O(1) work
    /// and wake fibers. A Rust panic in it ends the process.
    fn finalize(self, release: &mut dyn FnMut(Word));
}

/// The stamp of a handle that crosses a case's boundary in both
/// directions: a standard stream's `File` (D-2055). No case has this id,
/// since ids count up from 1 (D-2038).
pub(crate) const STAMP_ANY: u64 = u64::MAX;

/// A handle's boxed payload with its stamp (module documentation): the
/// stamp first, so [`stamp`] reads it without knowing `P`.
#[repr(C)]
struct Stamped<P> {
    /// The creating fiber's case word, 0 outside every case, or
    /// [`STAMP_ANY`].
    stamp: u64,
    /// The payload.
    inner: P,
}

/// The handle kinds with a payload: 40 to 43, 45 to 47 and 49 to 53.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandleKind {
    /// A channel's sending handle, `std::channel.Sender` (40).
    Sender,
    /// A channel's receiving handle, `std::channel.Receiver` (41).
    Receiver,
    /// A fiber handle, `std::fiber.Fiber` (42).
    Fiber,
    /// A scope handle, `std::fiber.Scope` (43).
    Scope,
    /// A file or a standard stream, `std::file.File` (45, D-982, D-1071).
    File,
    /// A TCP listener, `std::net.Listener` (46, D-982).
    Listener,
    /// A TCP connection, `std::net.Connection` (47, D-982).
    Connection,
    /// A child process, `std::process.Child` (49, D-1919).
    #[cfg_attr(
        all(not(any(unix, windows)), not(test)),
        expect(dead_code, reason = "children start on Unix and Windows only (D-1919)")
    )]
    Child,
    /// The reading end of a child's pipe, `std::process.Reader` (50).
    #[cfg_attr(
        all(not(any(unix, windows)), not(test)),
        expect(dead_code, reason = "children start on Unix and Windows only (D-1919)")
    )]
    Reader,
    /// The writing end of a child's pipe, `std::process.Writer` (51).
    #[cfg_attr(
        all(not(any(unix, windows)), not(test)),
        expect(dead_code, reason = "children start on Unix and Windows only (D-1919)")
    )]
    Writer,
    /// A hash in progress, `std::digest.Hasher` (52, D-2133).
    Hasher,
    /// The cell of a remembered element, `std::seq`'s private `Cell` (53,
    /// D-3285). It is named after the type that a program sees.
    Seq,
}

impl HandleKind {
    /// The kind's layout id.
    pub(crate) const fn id(self) -> LayoutId {
        match self {
            Self::Sender => ids::SENDER,
            Self::Receiver => ids::RECEIVER,
            Self::Fiber => ids::FIBER,
            Self::Scope => ids::SCOPE,
            Self::File => ids::FILE,
            Self::Listener => ids::LISTENER,
            Self::Connection => ids::CONNECTION,
            Self::Child => ids::CHILD,
            Self::Reader => ids::READER,
            Self::Writer => ids::WRITER,
            Self::Hasher => ids::HASHER,
            Self::Seq => ids::SEQ,
        }
    }

    /// The kind's registered layout.
    fn custom(self) -> &'static CustomKind {
        match self {
            Self::Sender => &SENDER_KIND,
            Self::Receiver => &RECEIVER_KIND,
            Self::Fiber => &FIBER_KIND,
            Self::Scope => &SCOPE_KIND,
            Self::File => &FILE_KIND,
            Self::Listener => &LISTENER_KIND,
            Self::Connection => &CONNECTION_KIND,
            Self::Child => &CHILD_KIND,
            Self::Reader => &READER_KIND,
            Self::Writer => &WRITER_KIND,
            Self::Hasher => &HASHER_KIND,
            Self::Seq => &SEQ_KIND,
        }
    }

    /// The bare type name of the kind, as the handle panic names it
    /// (D-2055): `Sender`, …, `Child`, `Reader`, `Writer`, `Hasher` or `Seq`, never with
    /// its module.
    pub(crate) fn name(self) -> &'static str {
        self.custom().name
    }
}

/// The size of a handle object with a payload: the header, the payload
/// pointer and the vtable pointer.
const HANDLE_SIZE: u64 = 24;

/// The offset of the payload pointer.
const PAYLOAD_OFFSET: usize = 8;

/// The offset of the vtable pointer.
const VTABLE_OFFSET: usize = 16;

/// The number of uniform words of a selector node (44).
pub(crate) const SELECTOR_WORDS: usize = 5;

/// The size of a selector node: the header and its words.
const SELECTOR_SIZE: u64 = 48;

/// The tag of a selector node's receive arm (module documentation).
pub(crate) const SELECTOR_RECEIVE: i64 = 0;

/// The tag of a selector node's timer arm.
pub(crate) const SELECTOR_AFTER: i64 = 1;

/// The tag of the empty selector, which ends every list.
pub(crate) const SELECTOR_EMPTY: i64 = 2;

/// The size of a captured context: the header, the map word, the stream
/// flag and the stream state.
const CONTEXT_SIZE: u64 = 32;

/// The offset of a captured context's bindings map word.
const CONTEXT_MAP_OFFSET: usize = 8;

/// The offset of a captured context's stream flag, a raw 0 or 1.
const CONTEXT_STREAM_OFFSET: usize = 16;

/// The offset of a captured context's raw stream state.
const CONTEXT_STATE_OFFSET: usize = 24;

/// Allocates a selector node (kind 44) with count 1 that owns `words`
/// (the layout of the module documentation), charged to the current
/// domain: the running fiber's, or a host thread's. The one constructor of
/// kind-44 objects. A request that cannot be served ends as
/// [`alloc::out_of_memory`] says, and the words are then not released.
#[must_use]
pub(crate) fn new_selector_node(words: [Word; SELECTOR_WORDS]) -> Word {
    register();
    let obj = alloc::alloc_object(SELECTOR_SIZE, abi::header(abi::RC_UNIQUE, 0, ids::SELECTOR));
    #[cfg(debug_assertions)]
    alloc::count_new_kind(None, ids::SELECTOR);
    let mut offset = object::to_usize(abi::HEADER_SIZE);
    for word in words {
        // SAFETY: a fresh node of `SELECTOR_SIZE` bytes: its five words
        // follow the header, each initialized here once.
        unsafe { object::write_field(obj, offset, word) };
        offset = offset.saturating_add(object::to_usize(abi::FIELD_SIZE));
    }
    object::ptr_to_word(obj)
}

/// The words of a live selector node, borrowed.
///
/// # Safety
///
/// `word` is a live selector node made by [`new_selector_node`].
pub(crate) unsafe fn selector_words(word: Word) -> [Word; SELECTOR_WORDS] {
    let obj = word_to_ptr(word);
    if cfg!(debug_assertions) {
        // SAFETY: forwarded from the caller; poisoning catches a freed
        // node here.
        unsafe { alloc::check_live(word, "reading a selector") };
        // SAFETY: a live object.
        let (_, id) = unsafe { scan_and_layout(obj) };
        if id != ids::SELECTOR {
            fatal(format_args!(
                "reading a selector reached an object of layout {id}"
            ));
        }
    }
    let mut words = [0; SELECTOR_WORDS];
    let mut offset = object::to_usize(abi::HEADER_SIZE);
    for slot in &mut words {
        // SAFETY: forwarded from the caller: the node's words follow its
        // header.
        *slot = unsafe { object::read_field(obj, offset) };
        offset = offset.saturating_add(object::to_usize(abi::FIELD_SIZE));
    }
    words
}

/// The word of an empty selector node that holds its stamp.
const SELECTOR_STAMP: usize = 2;

/// `selector::new`'s value: an empty selector node (tag 2), owned,
/// stamped with the case word of `ctx` (or of the current fiber for a
/// null `ctx`) in word 2 (D-2055).
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block.
#[must_use]
pub(crate) unsafe fn new_empty_selector(ctx: *mut ExecCtx) -> Word {
    // SAFETY: forwarded from the caller.
    let stamp = unsafe { stamp_of(ctx) };
    let Some(stamp) = i64::try_from(stamp).ok().and_then(abi::tag_int) else {
        fatal(format_args!(
            "a selector's stamp {stamp} is not a small `Int`"
        ))
    };
    let zero = crate::values::int_word(0);
    new_selector_node([
        zero,
        crate::values::int_word(SELECTOR_EMPTY),
        stamp,
        zero,
        zero,
    ])
}

/// The stamp of the selector `selector`: that of its base, the empty
/// node every list ends with (D-2055), found by following the previous
/// nodes. A base whose stamp word is not a small `Int`, or a list that
/// ends without a base, as one a test built, reads as 0.
///
/// # Safety
///
/// `selector` is a live selector node made by [`new_selector_node`].
pub(crate) unsafe fn selector_stamp(selector: Word) -> u64 {
    let mut node = selector;
    loop {
        // SAFETY: forwarded from the caller for the first node; a node
        // owns its previous one, which is live while it is.
        let words = unsafe { selector_words(node) };
        if abi::is_tagged_int(words[1]) && abi::untag_int(words[1]) == SELECTOR_EMPTY {
            let stamp = words[SELECTOR_STAMP];
            return if abi::is_tagged_int(stamp) {
                u64::try_from(abi::untag_int(stamp)).unwrap_or(0)
            } else {
                0
            };
        }
        if abi::is_tagged_int(words[0]) {
            return 0;
        }
        node = words[0];
    }
}

/// Allocates a captured context (kind 48) with count 1, charged to the
/// current domain, as [`new_selector_node`] is: it holds `map`, a
/// bindings map word (0 for the empty context), and `stream`, the state of
/// a seeded stream if it holds one (D-1566, D-1574). `map` is borrowed:
/// the object takes its own reference only after the allocation, so a
/// request that cannot be served raises `out of memory` (D-642) with
/// nothing taken. The object never changes after this call.
///
/// # Safety
///
/// `map` is 0 or a live bindings map.
#[must_use]
pub(crate) unsafe fn new_context(map: Word, stream: Option<u64>) -> Word {
    register();
    let obj = alloc::alloc_object(CONTEXT_SIZE, abi::header(abi::RC_UNIQUE, 0, ids::CONTEXT));
    #[cfg(debug_assertions)]
    alloc::count_new_kind(None, ids::CONTEXT);
    // SAFETY: forwarded from the caller; 0 is a no-op.
    unsafe { crate::rc::dup(map) };
    let (flag, state) = stream.map_or((0, 0), |state| (1, state));
    // SAFETY: a fresh object of `CONTEXT_SIZE` bytes: its three words
    // follow the header, each written here once.
    unsafe {
        object::write_field(obj, CONTEXT_MAP_OFFSET, map);
        object::write_field(obj, CONTEXT_STREAM_OFFSET, flag);
        object::write_field(obj, CONTEXT_STATE_OFFSET, state);
    }
    object::ptr_to_word(obj)
}

/// The bindings map word (0 for the empty context) and the stream state
/// of a live captured context, borrowed.
///
/// # Safety
///
/// `word` is a live captured context made by [`new_context`].
pub(crate) unsafe fn context_parts(word: Word) -> (Word, Option<u64>) {
    let obj = word_to_ptr(word);
    if cfg!(debug_assertions) {
        // SAFETY: forwarded from the caller; poisoning catches a freed
        // context here.
        unsafe { alloc::check_live(word, "reading a captured context") };
        // SAFETY: a live object.
        let (_, id) = unsafe { scan_and_layout(obj) };
        if id != ids::CONTEXT {
            fatal(format_args!(
                "reading a captured context reached an object of layout {id}"
            ));
        }
    }
    // SAFETY: forwarded from the caller: `new_context` wrote the three
    // words after the header.
    let (map, flag, state) = unsafe {
        (
            object::read_field(obj, CONTEXT_MAP_OFFSET),
            object::read_field(obj, CONTEXT_STREAM_OFFSET),
            object::read_field(obj, CONTEXT_STATE_OFFSET),
        )
    };
    (map, (flag != 0).then_some(state))
}

/// How a handle object reaches its payload's type: written once by
/// [`new_handle`], one static table per payload type.
#[derive(Debug)]
struct PayloadVtable {
    /// Finalizes the boxed payload at the given address and frees it.
    finalize: unsafe fn(*mut (), &mut dyn FnMut(Word)),
    /// The payload's type, which [`payload`] checks in debug builds.
    type_id: fn() -> TypeId,
}

/// The vtable of the payload type `P`.
struct VtableOf<P>(PhantomData<P>);

impl<P: HandlePayload> VtableOf<P> {
    /// A static table, one per payload type.
    const VTABLE: &'static PayloadVtable = &PayloadVtable {
        finalize: finalize_payload::<P>,
        type_id: TypeId::of::<P>,
    };
}

/// [`PayloadVtable::finalize`] of the payload type `P`: moves the payload
/// out of its box, frees the box, and finalizes the payload.
///
/// # Safety
///
/// `data` is the pointer [`new_handle_stamped`] took from a
/// `Box<Stamped<P>>`, given here once.
unsafe fn finalize_payload<P: HandlePayload>(data: *mut (), release: &mut dyn FnMut(Word)) {
    // The box is freed at the end of the block, before `finalize` runs.
    let inner = {
        // SAFETY: forwarded from the caller: the box's own pointer,
        // released once, so the box is rebuilt and dropped once.
        let stamped = unsafe { Box::from_raw(data.cast::<Stamped<P>>()) };
        let Stamped { inner, .. } = *stamped;
        inner
    };
    inner.finalize(release);
}

/// The pointer to the boxed [`Stamped`] payload and the vtable of a
/// handle object with a payload.
///
/// # Safety
///
/// `obj` points to a live (or dying) handle object with a payload made
/// by [`new_handle_stamped`].
#[expect(
    clippy::cast_ptr_alignment,
    reason = "objects are 8-aligned and the two pointers are at offsets 8 and 16"
)]
unsafe fn parts(obj: *const u8) -> (*mut (), &'static PayloadVtable) {
    // SAFETY: forwarded from the caller: `new_handle` wrote both pointers,
    // 8-aligned, and the vtable is a static table.
    unsafe {
        (
            obj.add(PAYLOAD_OFFSET).cast::<*mut ()>().read(),
            obj.add(VTABLE_OFFSET)
                .cast::<&'static PayloadVtable>()
                .read(),
        )
    }
}

/// Allocates a handle of `kind` that owns `payload`, with count 1, charged
/// to `ctx`'s domain (or, with a null `ctx`, the current fiber's or the
/// host's), stamped with that fiber's case word (D-2038, D-2055), or 0
/// for host code. A request that cannot be served ends as
/// [`alloc::out_of_memory`] says, and the payload is then dropped without
/// being finalized.
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block.
pub(crate) unsafe fn new_handle<P: HandlePayload>(
    ctx: *mut ExecCtx,
    kind: HandleKind,
    payload: P,
) -> Word {
    // SAFETY: forwarded from the caller.
    let stamp = unsafe { stamp_of(ctx) };
    // SAFETY: forwarded from the caller.
    unsafe { new_handle_stamped(ctx, kind, payload, stamp) }
}

/// [`new_handle`] with the stamp `stamp`: [`STAMP_ANY`] for a standard
/// stream (D-2055).
///
/// # Safety
///
/// As for [`new_handle`].
#[expect(
    clippy::cast_ptr_alignment,
    reason = "objects are 8-aligned and the two pointers are at offsets 8 and 16"
)]
pub(crate) unsafe fn new_handle_stamped<P: HandlePayload>(
    ctx: *mut ExecCtx,
    kind: HandleKind,
    payload: P,
    stamp: u64,
) -> Word {
    register();
    // SAFETY: forwarded from the caller.
    let obj = unsafe { alloc::alloc_for(ctx, HANDLE_SIZE, abi::header(1, 0, kind.id())) };
    // SAFETY: forwarded from the caller: null or the running fiber's
    // control block, live while it runs.
    #[cfg(debug_assertions)]
    alloc::count_new_kind(unsafe { ctx.as_ref() }, kind.id());
    let data = Box::into_raw(Box::new(Stamped {
        stamp,
        inner: payload,
    }))
    .cast::<()>();
    // SAFETY: a fresh 24-byte, 8-aligned object: the payload pointer goes
    // at offset 8, the vtable pointer at 16.
    unsafe {
        obj.add(PAYLOAD_OFFSET).cast::<*mut ()>().write(data);
        obj.add(VTABLE_OFFSET)
            .cast::<&'static PayloadVtable>()
            .write(VtableOf::<P>::VTABLE);
    }
    object::ptr_to_word(obj)
}

/// The payload of the handle `word`, borrowed for as long as the caller
/// keeps a reference to the handle. Debug builds check that the handle is
/// of `kind` and its payload of type `P`, and end the process otherwise.
///
/// # Safety
///
/// `word` is a live handle of `kind` made by [`new_handle`] with a payload
/// of type `P`, and stays live for `'a`.
pub(crate) unsafe fn payload<'a, P: HandlePayload>(word: Word, kind: HandleKind) -> &'a P {
    // SAFETY: forwarded from the caller.
    let (data, vtable) = unsafe { checked_parts(word, kind) };
    if cfg!(debug_assertions) && (vtable.type_id)() != TypeId::of::<P>() {
        fatal(format_args!(
            "reading a `{kind:?}` handle with the wrong payload type"
        ));
    }
    // SAFETY: the payload is a live `Stamped<P>` (checked above in debug
    // builds), owned by the handle, which the caller keeps live for `'a`;
    // it is only ever shared.
    unsafe { &(*data.cast::<Stamped<P>>()).inner }
}

/// [`parts`] of the handle `word`. Debug builds check that it is a live
/// handle of `kind`, and end the process otherwise.
///
/// # Safety
///
/// `word` is a live handle of `kind` made by [`new_handle_stamped`].
unsafe fn checked_parts(word: Word, kind: HandleKind) -> (*mut (), &'static PayloadVtable) {
    let obj = word_to_ptr(word);
    if cfg!(debug_assertions) {
        if abi::is_tagged_int(word) || word == 0 {
            fatal(format_args!(
                "reading a `{kind:?}` handle reached the word {word:#x}"
            ));
        }
        // SAFETY: forwarded from the caller; poisoning catches a freed
        // handle here.
        unsafe { alloc::check_live(word, "reading a handle") };
        // SAFETY: a live object.
        let (_, id) = unsafe { scan_and_layout(obj) };
        if id != kind.id() {
            fatal(format_args!(
                "reading a `{kind:?}` handle reached an object of layout {id}"
            ));
        }
    }
    // SAFETY: forwarded from the caller: a live handle with a payload.
    unsafe { parts(obj) }
}

/// The stamp of the handle `word` (module documentation). Debug builds
/// check it as [`payload`] does.
///
/// # Safety
///
/// `word` is a live handle of `kind` made by [`new_handle_stamped`].
pub(crate) unsafe fn stamp(word: Word, kind: HandleKind) -> u64 {
    // SAFETY: forwarded from the caller.
    let (data, _) = unsafe { checked_parts(word, kind) };
    // SAFETY: the payload is a live `Stamped<_>`, `repr(C)` with the
    // stamp as its first, 8-aligned word.
    unsafe { data.cast::<u64>().read() }
}

/// The stamp a handle made for `ctx` gets: the case word of `ctx`, or of
/// the current fiber for a null `ctx` (D-2038); 0 for host code.
///
/// # Safety
///
/// `ctx` is null or the running fiber's control block.
unsafe fn stamp_of(ctx: *mut ExecCtx) -> u64 {
    // SAFETY: forwarded from the caller: null or the running fiber's
    // control block, live while it runs.
    unsafe { ctx.as_ref() }
        .or_else(crate::entry::current_fiber)
        .map_or(0, |fiber| fiber.sched.case())
}

/// Whether a fiber in case `case` (not 0) may use a handle stamped
/// `stamp`: one made in that case, or a standard stream (D-2055).
#[inline]
pub(crate) const fn admits(stamp: u64, case: u64) -> bool {
    stamp == case || stamp == STAMP_ANY
}

/// [`payload`] for the running fiber `me`, checked (D-1840, D-2055): in a
/// case, a handle made outside it raises `a <kind> from outside the case
/// was used inside it` ([`check_in`]). Outside every case it is
/// [`payload`] and one load. A kernel calls it first inside its guard,
/// before it locks, reserves or arms anything, so the raise leaves nothing
/// to undo.
///
/// Call it only from a kernel reached through an `@std_context` wrapper,
/// first inside the kernel's guard: the wrapper publishes the wait frame
/// just before the call, so the panic is located at the user's call
/// (D-2032). Generated code never clears that word, and a frame left by an
/// earlier kernel can lie above the stack position again once the stack
/// regrows; it would then locate the panic at a wrong call. The walk is
/// bounds-checked, so it never crashes.
///
/// # Safety
///
/// As for [`payload`]; `me` is the running fiber's control block.
#[inline]
pub(crate) unsafe fn payload_in<'a, P: HandlePayload>(
    me: &ExecCtx,
    word: Word,
    kind: HandleKind,
) -> &'a P {
    let case = me.sched.case();
    if case != 0 {
        // SAFETY: forwarded from the caller.
        unsafe { check_in(me, case, word, kind) };
    }
    // SAFETY: forwarded from the caller.
    unsafe { payload(word, kind) }
}

/// Raises the handle panic on `me`, which runs in case `case` (not 0),
/// unless the handle `word` was made in that case or crosses (D-2055).
/// For a kernel that has tested the case word already, as one that also
/// decides does (one test for both). Its caller keeps to [`payload_in`]'s
/// rule: an `@std_context` kernel, first inside its guard.
///
/// # Safety
///
/// `word` is a live handle of `kind` made by [`new_handle_stamped`]; `me`
/// is the running fiber's control block.
#[inline]
pub(crate) unsafe fn check_in(me: &ExecCtx, case: u64, word: Word, kind: HandleKind) {
    // SAFETY: forwarded from the caller.
    if !admits(unsafe { stamp(word, kind) }, case) {
        outside_handle(me, kind.name());
    }
}

/// Raises the handle panic of a `Selector` on `me`, which runs in case
/// `case` (not 0), unless the base of `selector` was made in that case:
/// the base decides, whatever case the arms were added in (D-2055). The
/// arms' `Receiver`s are checked by the caller, which keeps to
/// [`payload_in`]'s rule: an `@std_context` kernel, first inside its guard.
///
/// # Safety
///
/// `selector` is a live selector node made by [`new_selector_node`];
/// `me` is the running fiber's control block.
pub(crate) unsafe fn check_selector_in(me: &ExecCtx, case: u64, selector: Word) {
    // SAFETY: forwarded from the caller.
    if !admits(unsafe { selector_stamp(selector) }, case) {
        outside_handle(me, SELECTOR_KIND.name);
    }
}

/// The handle panic (D-1850, D-2055): `a <name> from outside the case was
/// used inside it`, an `Explicit` panic located at the call in the
/// user's code that reached the kernel, found from the fiber's published
/// wait frame as a deadlock line is, with its backtrace starting there
/// (D-2032, D-1040); `<unknown location>` when no frame is published.
/// Nothing is held when it raises.
#[cold]
#[inline(never)]
fn outside_handle(me: &ExecCtx, name: &'static str) -> ! {
    let message = format!("a {name} from outside the case was used inside it");
    let location =
        wait_location(me).map_or_else(|| UNKNOWN_LOCATION.to_owned(), |at| at.to_string());
    crate::unwind::raise::raise_from_wait(
        Some(std::ptr::from_ref(me).cast_mut()),
        PanicReport::new(PanicKind::Explicit, Some(&message), &location),
    )
}

/// The location of the call outside package `std` that reached the
/// running fiber `me`'s kernel: the walk of [`locate::locate`] from its
/// published wait frame (D-856, D-868), when that frame lies in its stack
/// above the current position ([`backtrace::wait_start`]); `None`
/// otherwise.
fn wait_location(me: &ExecCtx) -> Option<Location> {
    let (low, high) = me.stack_bounds();
    match backtrace::wait_start(me.wait_frame(), crate::panic::stack_position(), high) {
        Start::Wait { fp } => locate::locate(fp, low, high),
        Start::Unknown | Start::Frame { .. } | Start::Named { .. } => None,
    }
}

unsafe fn handle_size(_: Word) -> u64 {
    HANDLE_SIZE
}

/// Kinds with a payload hold no Cheby word in the object itself; what their
/// payload owns it gives up when finalized.
unsafe fn handle_children(_: Word, _: &mut dyn FnMut(Word)) {}

/// The finalizer of the kinds with a payload: finalizes and frees it.
///
/// # Safety `word` is a dying handle with a payload made by
/// [`new_handle`], finalized once.
unsafe fn handle_finalize(word: Word, release: &mut dyn FnMut(Word)) {
    // SAFETY: forwarded from the caller.
    let (data, vtable) = unsafe { parts(word_to_ptr(word)) };
    // SAFETY: the payload of a dying handle, given up once (the free
    // worklist takes each object once).
    unsafe { (vtable.finalize)(data, release) };
}

unsafe fn selector_size(_: Word) -> u64 {
    SELECTOR_SIZE
}

/// Visits a selector node's five words.
///
/// # Safety `word` is a live (or dying) selector node.
unsafe fn selector_children(word: Word, visit: &mut dyn FnMut(Word)) {
    let obj = word_to_ptr(word);
    let mut offset = abi::HEADER_SIZE;
    for _ in 0..SELECTOR_WORDS {
        // SAFETY: the node's words follow its header.
        visit(unsafe { object::read_field(obj, object::to_usize(offset)) });
        offset = offset.saturating_add(abi::FIELD_SIZE);
    }
}

unsafe fn context_size(_: Word) -> u64 {
    CONTEXT_SIZE
}

/// Visits a captured context's map word only: the stream flag and state
/// are raw words.
///
/// # Safety `word` is a live (or dying) captured context.
unsafe fn context_children(word: Word, visit: &mut dyn FnMut(Word)) {
    // SAFETY: the map word follows the header.
    visit(unsafe { object::read_field(word_to_ptr(word), CONTEXT_MAP_OFFSET) });
}

/// A handle kind with a payload.
const fn handle_kind(name: &'static str) -> CustomKind {
    CustomKind {
        name,
        size: handle_size,
        children: handle_children,
        equal: None,
        hash: None,
        debug: None,
        handle: true,
        finalize: Some(handle_finalize),
        shape: layout::KindShape::Opaque,
    }
}

static SENDER_KIND: CustomKind = handle_kind("Sender");
static RECEIVER_KIND: CustomKind = handle_kind("Receiver");
static FIBER_KIND: CustomKind = handle_kind("Fiber");
static SCOPE_KIND: CustomKind = handle_kind("Scope");
static FILE_KIND: CustomKind = handle_kind("File");
static LISTENER_KIND: CustomKind = handle_kind("Listener");
static CONNECTION_KIND: CustomKind = handle_kind("Connection");
static CHILD_KIND: CustomKind = handle_kind("Child");
static READER_KIND: CustomKind = handle_kind("Reader");
static WRITER_KIND: CustomKind = handle_kind("Writer");
static HASHER_KIND: CustomKind = handle_kind("Hasher");
static SEQ_KIND: CustomKind = handle_kind("Seq");

/// The selector node kind.
static SELECTOR_KIND: CustomKind = CustomKind {
    name: "Selector",
    size: selector_size,
    children: selector_children,
    equal: None,
    hash: None,
    debug: None,
    handle: true,
    finalize: None,
    shape: layout::KindShape::Opaque,
};

/// The captured context kind (D-1566).
static CONTEXT_KIND: CustomKind = CustomKind {
    name: "Context",
    size: context_size,
    children: context_children,
    equal: None,
    hash: None,
    debug: None,
    handle: true,
    finalize: None,
    shape: layout::KindShape::Opaque,
};

/// Registers the fourteen kinds once per process. The layout table's builtin
/// initialization calls it, so they are known before any object exists.
pub(crate) fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for (id, kind) in [
            (ids::SENDER, &SENDER_KIND),
            (ids::RECEIVER, &RECEIVER_KIND),
            (ids::FIBER, &FIBER_KIND),
            (ids::SCOPE, &SCOPE_KIND),
            (ids::SELECTOR, &SELECTOR_KIND),
            (ids::FILE, &FILE_KIND),
            (ids::LISTENER, &LISTENER_KIND),
            (ids::CONNECTION, &CONNECTION_KIND),
            (ids::CONTEXT, &CONTEXT_KIND),
            (ids::CHILD, &CHILD_KIND),
            (ids::READER, &READER_KIND),
            (ids::WRITER, &WRITER_KIND),
            (ids::HASHER, &HASHER_KIND),
            (ids::SEQ, &SEQ_KIND),
        ] {
            if let Err(error) = layout::register_builtin(id, LayoutInfo::custom(kind)) {
                fatal(format_args!("cannot register handle layout {id}: {error}"));
            }
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::alloc::{Domain, with_domain};
    use crate::entry::{EntryConfig, EntryMode, EntryOutcome, run_task};
    use crate::generic::{self, Reached};
    use crate::locate::FRAME_ALIGN;
    use crate::rc;
    use crate::unwind::guard::guarded;
    use crate::unwind::record::{UnwindRecord, take_unwound};
    use crate::values::{int_word, string, tuple};

    /// A payload that counts its finalizations and owns some words.
    #[derive(Debug)]
    pub(crate) struct Counted {
        pub(crate) finalized: Arc<AtomicUsize>,
        pub(crate) owned: Vec<Word>,
    }

    impl HandlePayload for Counted {
        fn finalize(self, release: &mut dyn FnMut(Word)) {
            self.finalized.fetch_add(1, Ordering::Relaxed);
            for word in &self.owned {
                release(*word);
            }
        }
    }

    /// A handle of `kind` owning `owned`, counting into `finalized`.
    pub(crate) fn counted(
        kind: HandleKind,
        finalized: &Arc<AtomicUsize>,
        owned: Vec<Word>,
    ) -> Word {
        let payload = Counted {
            finalized: Arc::clone(finalized),
            owned,
        };
        // SAFETY: a null context charges the host thread's domain.
        unsafe { new_handle(std::ptr::null_mut(), kind, payload) }
    }

    /// A selector node holding `words` (owned).
    pub(crate) fn selector(words: [Word; SELECTOR_WORDS]) -> Word {
        new_selector_node(words)
    }

    /// A captured context holding `map` (owned: the context takes its own
    /// reference, and this one is given up) and `stream`.
    pub(crate) fn captured(map: Word, stream: Option<u64>) -> Word {
        // SAFETY: tests pass 0 or a live map.
        let word = unsafe { new_context(map, stream) };
        release([map]);
        word
    }

    pub(crate) const KINDS: [HandleKind; 4] = [
        HandleKind::Sender,
        HandleKind::Receiver,
        HandleKind::Fiber,
        HandleKind::Scope,
    ];

    fn text(word: Word) -> String {
        // SAFETY: tests pass live words.
        unsafe { generic::debug_string(word) }
    }

    fn eq(a: Word, b: Word) -> Result<bool, Reached> {
        // SAFETY: tests pass live words.
        unsafe { generic::equal(a, b) }
    }

    fn hashed(word: Word) -> Result<u64, Reached> {
        // SAFETY: tests pass live words.
        unsafe { generic::hash_with_seed(word, 42) }
    }

    fn release(words: impl IntoIterator<Item = Word>) {
        for word in words {
            // SAFETY: tests release the references they own.
            unsafe { rc::drop(word) };
        }
    }

    #[test]
    fn the_kinds_are_registered_at_40_to_53() {
        // Any builtin lookup registers them.
        assert!(layout::get(ids::STRING).is_some());
        for (id, name) in [
            (ids::SENDER, "Sender"),
            (ids::RECEIVER, "Receiver"),
            (ids::FIBER, "Fiber"),
            (ids::SCOPE, "Scope"),
            (ids::SELECTOR, "Selector"),
            (ids::FILE, "File"),
            (ids::LISTENER, "Listener"),
            (ids::CONNECTION, "Connection"),
            (ids::CONTEXT, "Context"),
            (ids::CHILD, "Child"),
            (ids::READER, "Reader"),
            (ids::WRITER, "Writer"),
            (ids::HASHER, "Hasher"),
            (ids::SEQ, "Seq"),
        ] {
            let info = layout::get(id).unwrap();
            assert_eq!(&*info.type_name, name);
            assert!(info.is_external(), "{name}");
        }
        for kind in KINDS {
            assert_eq!(
                layout::get(kind.id()).map(|info| &*info.type_name),
                Some(format!("{kind:?}").as_str())
            );
        }
    }

    /// D-233 through the external-value path: `<Name>`, and `==` and
    /// hashing stop with the catchable `Reached::Function`, never the
    /// fatal error of a kind without equality.
    #[test]
    fn handles_print_their_name_and_stop_equality_and_hashing() {
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            let finalized = Arc::new(AtomicUsize::new(0));
            let mut handles: Vec<(Word, &str)> = KINDS
                .iter()
                .zip(["<Sender>", "<Receiver>", "<Fiber>", "<Scope>"])
                .map(|(kind, name)| (counted(*kind, &finalized, Vec::new()), name))
                .collect();
            handles.push((selector([int_word(0); SELECTOR_WORDS]), "<Selector>"));
            // D-1566: a captured context, empty and holding a map and a
            // stream.
            handles.push((captured(0, None), "<Context>"));
            handles.push((captured(map_of_one(), Some(7)), "<Context>"));
            for (word, name) in handles {
                assert_eq!(text(word), name);
                assert_eq!(eq(word, word), Err(Reached::Function), "{name}");
                assert_eq!(hashed(word), Err(Reached::Function), "{name}");
                // SAFETY: a live handle; the tuple takes the new reference.
                unsafe { rc::dup(word) };
                let pair = tuple(&[int_word(1), word]);
                assert_eq!(text(pair), format!("(1, {name})"));
                assert_eq!(eq(pair, pair), Err(Reached::Function));
                assert_eq!(hashed(pair), Err(Reached::Function));
                let other = tuple(&[int_word(2), string("x")]);
                assert_eq!(eq(pair, other), Ok(false));
                release([pair, other, word]);
            }
            assert_eq!(finalized.load(Ordering::Relaxed), 4);
        });
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }

    #[test]
    fn the_finalizer_runs_once_when_the_last_reference_goes() {
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            for kind in KINDS {
                let finalized = Arc::new(AtomicUsize::new(0));
                let owned = string("owned by the payload");
                let word = counted(kind, &finalized, vec![owned, int_word(3)]);
                // SAFETY: a live handle: two more references, then three
                // drops.
                unsafe {
                    rc::dup(word);
                    rc::dup(word);
                    rc::drop(word);
                    rc::drop(word);
                }
                assert_eq!(finalized.load(Ordering::Relaxed), 0);
                assert_eq!(domain.live_objects(), 2);
                // SAFETY: the last reference.
                unsafe { rc::drop(word) };
                assert_eq!(finalized.load(Ordering::Relaxed), 1);
                assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
            }
        });
    }

    /// A shared handle (negative count) is finalized once, by whichever
    /// thread drops the last reference.
    #[test]
    fn a_shared_handle_is_finalized_once() {
        let domain = Domain::new();
        for kind in KINDS {
            let finalized = Arc::new(AtomicUsize::new(0));
            let word = with_domain(Arc::clone(&domain), || {
                let word = counted(kind, &finalized, vec![string("payload word")]);
                // SAFETY: a live handle only this thread uses so far.
                unsafe { rc::mark_shared(word) };
                // SAFETY: as above.
                assert_eq!(unsafe { object::load_rc(word_to_ptr(word)) }, -1);
                word
            });
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    // SAFETY: a live shared handle: one reference per thread.
                    unsafe { rc::dup(word) };
                    let domain = Arc::clone(&domain);
                    std::thread::spawn(move || {
                        with_domain(domain, || {
                            // SAFETY: this thread's reference.
                            unsafe { rc::drop(word) };
                        });
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            assert_eq!(finalized.load(Ordering::Relaxed), 0);
            with_domain(Arc::clone(&domain), || {
                // SAFETY: the last reference.
                unsafe { rc::drop(word) };
            });
            assert_eq!(finalized.load(Ordering::Relaxed), 1);
        }
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }

    #[test]
    fn payloads_are_read_back() {
        let finalized = Arc::new(AtomicUsize::new(0));
        let word = counted(HandleKind::Fiber, &finalized, vec![int_word(9)]);
        // SAFETY: a live `Fiber` handle with a `Counted` payload.
        let payload = unsafe { payload::<Counted>(word, HandleKind::Fiber) };
        assert_eq!(payload.owned, [int_word(9)]);
        assert!(Arc::ptr_eq(&payload.finalized, &finalized));
        release([word]);
        assert_eq!(finalized.load(Ordering::Relaxed), 1);
    }

    /// A selector node releases its five words when it is freed, and the
    /// handles among them are finalized.
    #[test]
    fn selector_nodes_release_their_words() {
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            let finalized = Arc::new(AtomicUsize::new(0));
            let receiver = counted(HandleKind::Receiver, &finalized, Vec::new());
            let previous = selector([int_word(0); SELECTOR_WORDS]);
            let node = selector([
                receiver,
                string("apply"),
                previous,
                int_word(5),
                object::nil(),
            ]);
            assert_eq!(domain.live_objects(), 4);
            release([node]);
            assert_eq!(finalized.load(Ordering::Relaxed), 1);
        });
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }

    /// Runs `body` on an isolated entry of its own; it releases every word
    /// it makes and leaves the fiber's case word at 0.
    fn on_entry(body: impl FnOnce(&ExecCtx) + Send + 'static) {
        // SAFETY: the task follows the runtime's conventions: it releases
        // every word it makes.
        let outcome = unsafe {
            run_task(&EntryConfig::new(EntryMode::Test), move || {
                body(crate::entry::current_fiber().unwrap());
                1
            })
        };
        assert_eq!(outcome.unwrap(), EntryOutcome::Returned(1));
    }

    fn ctx_of(me: &ExecCtx) -> *mut ExecCtx {
        std::ptr::from_ref(me).cast_mut()
    }

    /// A handle of `kind` with an empty `Counted` payload, made for `me`.
    fn made_by(me: &ExecCtx, kind: HandleKind, finalized: &Arc<AtomicUsize>) -> Word {
        let payload = Counted {
            finalized: Arc::clone(finalized),
            owned: Vec::new(),
        };
        // SAFETY: the running fiber's control block.
        unsafe { new_handle(ctx_of(me), kind, payload) }
    }

    /// The report of the panic that `body` raised on `me` under a
    /// kernel's guard, with the flag cleared; `None` when it raised nothing.
    fn raised(me: &ExecCtx, body: impl FnOnce()) -> Option<PanicReport> {
        guarded(Some(ctx_of(me)), body);
        match take_unwound(me) {
            None => None,
            Some(UnwindRecord::Panic(report)) => Some(report),
            Some(other) => panic!("not a panic: {other:?}"),
        }
    }

    /// The message of the panic that a checked read of the handle `word`
    /// of `kind` raises on `me`, which must be the `Explicit` handle
    /// panic, at `<unknown location>` since no wait frame is published;
    /// `None` when the read passes.
    fn refused(me: &ExecCtx, word: Word, kind: HandleKind) -> Option<String> {
        let mut read = None;
        let report = raised(me, || {
            // SAFETY: a live handle of `kind` with a `Counted` payload.
            let payload = unsafe { payload_in::<Counted>(me, word, kind) };
            read = Some(payload.owned.len());
        });
        report.map(|report| {
            assert_eq!(report.kind, PanicKind::Explicit);
            assert_eq!(report.location, UNKNOWN_LOCATION);
            assert_eq!(read, None, "the payload was read before the raise");
            report.message
        })
    }

    /// D-750 and the stamps: a handle keeps the stamp it was made with,
    /// beside its payload, in an object that stays 24 bytes; its finalizer
    /// runs once and gets the payload whole.
    #[test]
    fn a_handle_keeps_its_stamp_beside_its_payload() {
        assert_eq!(HANDLE_SIZE, 24);
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            for kind in KINDS {
                let finalized = Arc::new(AtomicUsize::new(0));
                let owned = string("owned by the payload");
                let before = domain.live_bytes();
                // Host code is in no case.
                let host = counted(kind, &finalized, vec![int_word(4)]);
                let given = Counted {
                    finalized: Arc::clone(&finalized),
                    owned: vec![owned],
                };
                // SAFETY: a null context charges the host thread's domain.
                let stamped = unsafe { new_handle_stamped(std::ptr::null_mut(), kind, given, 7) };
                let given = Counted {
                    finalized: Arc::clone(&finalized),
                    owned: Vec::new(),
                };
                // SAFETY: as above.
                let any =
                    unsafe { new_handle_stamped(std::ptr::null_mut(), kind, given, STAMP_ANY) };
                // SAFETY: live handles of `kind`.
                unsafe {
                    assert_eq!(stamp(host, kind), 0);
                    assert_eq!(stamp(stamped, kind), 7);
                    assert_eq!(stamp(any, kind), STAMP_ANY);
                    assert_eq!(payload::<Counted>(host, kind).owned, [int_word(4)]);
                    assert_eq!(payload::<Counted>(stamped, kind).owned, [owned]);
                }
                // Three handles and the payload's string: the handles are
                // 24 bytes each, the stamp is not among them.
                assert_eq!(domain.live_objects(), 4);
                assert_eq!(domain.live_bytes() - before, 3 * 24);
                release([host, stamped, any]);
                assert_eq!(finalized.load(Ordering::Relaxed), 3, "{kind:?}");
                assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
            }
        });
    }

    /// D-2038, D-2055: a handle and an empty selector take the case word
    /// of the fiber that makes them, also through a null context; a
    /// selector's stamp is its base's, whatever its arms were added in.
    #[test]
    fn a_handle_takes_the_case_word_of_its_maker() {
        on_entry(|me| {
            let finalized = Arc::new(AtomicUsize::new(0));
            let outside = made_by(me, HandleKind::Sender, &finalized);
            // SAFETY: the running fiber's control block.
            let base_outside = unsafe { new_empty_selector(ctx_of(me)) };
            me.sched.set_case(5);
            let inside = made_by(me, HandleKind::Sender, &finalized);
            let payload = Counted {
                finalized: Arc::clone(&finalized),
                owned: Vec::new(),
            };
            // SAFETY: a null context is the current fiber.
            let through_null =
                unsafe { new_handle(std::ptr::null_mut(), HandleKind::Fiber, payload) };
            // SAFETY: as above.
            let base_inside = unsafe { new_empty_selector(std::ptr::null_mut()) };
            let receiver = made_by(me, HandleKind::Receiver, &finalized);
            // An arm added in the case on the outside base, as
            // `selector::receive` adds one: the node owns the base.
            let arm = new_selector_node([
                base_outside,
                int_word(SELECTOR_RECEIVE),
                receiver,
                int_word(0),
                string("apply"),
            ]);
            me.sched.set_case(0);
            // SAFETY: live handles and selectors.
            unsafe {
                assert_eq!(stamp(outside, HandleKind::Sender), 0);
                assert_eq!(stamp(inside, HandleKind::Sender), 5);
                assert_eq!(stamp(through_null, HandleKind::Fiber), 5);
                assert_eq!(selector_stamp(base_inside), 5);
                assert_eq!(selector_stamp(arm), 0, "the base decides");
                assert_eq!(selector_words(base_inside)[SELECTOR_STAMP], int_word(5));
            }
            release([outside, inside, through_null, base_inside, arm]);
            assert_eq!(finalized.load(Ordering::Relaxed), 4);
        });
    }

    /// D-1840, D-2055, finding 16: inside a case a handle from outside it
    /// is refused with the panic naming its type, before its payload is
    /// read; one made in the case, or a standard stream's, passes. Outside
    /// every case nothing is checked, a stamp of a case included.
    #[test]
    fn a_handle_from_outside_the_case_is_refused_inside_it() {
        on_entry(|me| {
            let finalized = Arc::new(AtomicUsize::new(0));
            let outside = made_by(me, HandleKind::Sender, &finalized);
            let dropped = made_by(me, HandleKind::Sender, &finalized);
            let payload = Counted {
                finalized: Arc::clone(&finalized),
                owned: Vec::new(),
            };
            // SAFETY: the running fiber's control block.
            let any =
                unsafe { new_handle_stamped(ctx_of(me), HandleKind::File, payload, STAMP_ANY) };
            assert_eq!(refused(me, outside, HandleKind::Sender), None, "no case");
            me.sched.set_case(5);
            // A release in the case never checks: the last reference to a
            // handle from outside goes, and its finalizer runs (D-2055).
            assert!(
                raised(me, || release([dropped])).is_none(),
                "a release checked"
            );
            assert_eq!(finalized.load(Ordering::Relaxed), 1);
            let inside = made_by(me, HandleKind::Sender, &finalized);
            assert_eq!(
                refused(me, outside, HandleKind::Sender).as_deref(),
                Some("a Sender from outside the case was used inside it")
            );
            assert_eq!(refused(me, inside, HandleKind::Sender), None);
            assert_eq!(refused(me, any, HandleKind::File), None, "a stream crosses");
            // Another case refuses this case's handle.
            me.sched.set_case(6);
            assert_eq!(
                refused(me, inside, HandleKind::Sender).as_deref(),
                Some("a Sender from outside the case was used inside it")
            );
            assert_eq!(refused(me, any, HandleKind::File), None);
            // Outside every case a stamp of a case is no error.
            me.sched.set_case(0);
            assert_eq!(refused(me, inside, HandleKind::Sender), None);
            assert_eq!(refused(me, outside, HandleKind::Sender), None);
            release([outside, inside, any]);
            assert_eq!(finalized.load(Ordering::Relaxed), 4);
        });
    }

    /// D-2032: the handle panic reads its location from the published wait
    /// frame only when that frame lies in the stack above the current
    /// position and is aligned. A frame below the position, one past the
    /// stack's top and a misaligned one give `<unknown location>` and are
    /// never walked.
    #[test]
    fn a_wait_frame_outside_the_stack_gives_no_location() {
        on_entry(|me| {
            let finalized = Arc::new(AtomicUsize::new(0));
            let outside = made_by(me, HandleKind::Sender, &finalized);
            let (low, high) = me.stack_bounds();
            let here = crate::panic::stack_position();
            let aligned = |word: usize| word & !(FRAME_ALIGN - 1);
            let frames = [
                aligned(low) + FRAME_ALIGN,
                aligned(high) + FRAME_ALIGN,
                aligned(here) + 1,
            ];
            me.sched.set_case(5);
            for frame in frames {
                me.set_wait_frame(frame);
                // `refused` asserts `<unknown location>`.
                assert_eq!(
                    refused(me, outside, HandleKind::Sender).as_deref(),
                    Some("a Sender from outside the case was used inside it"),
                    "{frame:#x}"
                );
            }
            me.set_wait_frame(0);
            me.sched.set_case(0);
            release([outside]);
            assert_eq!(finalized.load(Ordering::Relaxed), 1);
        });
    }

    /// D-2055: the panic names the bare type of each of the ten handle
    /// kinds with a payload, never its module.
    #[test]
    fn the_handle_panic_names_the_bare_type() {
        const NAMES: [(HandleKind, &str); 10] = [
            (HandleKind::Sender, "Sender"),
            (HandleKind::Receiver, "Receiver"),
            (HandleKind::Fiber, "Fiber"),
            (HandleKind::Scope, "Scope"),
            (HandleKind::File, "File"),
            (HandleKind::Listener, "Listener"),
            (HandleKind::Connection, "Connection"),
            (HandleKind::Child, "Child"),
            (HandleKind::Reader, "Reader"),
            (HandleKind::Writer, "Writer"),
        ];
        register();
        for (kind, name) in NAMES {
            assert_eq!(kind.name(), name);
            assert_eq!(
                layout::get(kind.id()).map(|info| info.type_name.to_string()),
                Some(name.to_owned())
            );
        }
        on_entry(|me| {
            let finalized = Arc::new(AtomicUsize::new(0));
            for (kind, name) in NAMES {
                let word = made_by(me, kind, &finalized);
                me.sched.set_case(9);
                let message = refused(me, word, kind);
                me.sched.set_case(0);
                assert_eq!(
                    message,
                    Some(format!("a {name} from outside the case was used inside it"))
                );
                release([word]);
            }
            assert_eq!(finalized.load(Ordering::Relaxed), NAMES.len());
        });
    }

    /// D-2055: a selector whose base was made outside the case is refused
    /// inside it, even when its arms were added inside; one whose base was
    /// made in the case passes. Outside every case nothing is checked.
    #[test]
    fn a_selector_is_refused_by_its_base() {
        on_entry(|me| {
            // SAFETY: the running fiber's control block.
            let outside = unsafe { new_empty_selector(ctx_of(me)) };
            me.sched.set_case(3);
            // SAFETY: as above.
            let inside = unsafe { new_empty_selector(ctx_of(me)) };
            let arm = |previous: Word| {
                new_selector_node([
                    previous,
                    int_word(SELECTOR_AFTER),
                    int_word(1),
                    int_word(0),
                    string("apply"),
                ])
            };
            let outside = arm(outside);
            let inside = arm(arm(inside));
            let check = |selector: Word| {
                raised(me, || {
                    // SAFETY: a live selector; the running fiber.
                    unsafe { check_selector_in(me, me.sched.case(), selector) };
                })
                .map(|report| {
                    assert_eq!(report.kind, PanicKind::Explicit);
                    assert_eq!(report.location, UNKNOWN_LOCATION);
                    report.message
                })
            };
            assert_eq!(
                check(outside).as_deref(),
                Some("a Selector from outside the case was used inside it")
            );
            assert_eq!(check(inside), None);
            me.sched.set_case(0);
            // SAFETY: live selectors.
            unsafe {
                assert_eq!(selector_stamp(outside), 0);
                assert_eq!(selector_stamp(inside), 3);
            }
            release([outside, inside]);
        });
    }

    #[test]
    fn a_case_admits_its_own_stamp_and_the_streams() {
        assert!(admits(4, 4));
        assert!(admits(STAMP_ANY, 4));
        assert!(!admits(0, 4));
        assert!(!admits(5, 4));
    }

    /// The child side of `payload_checks_its_kind_and_type`: does nothing
    /// unless `CHEBY_RT_TEST_HANDLE` names a wrong read.
    #[test]
    fn payload_check_child() {
        #[derive(Debug)]
        struct Other;
        impl HandlePayload for Other {
            fn finalize(self, _: &mut dyn FnMut(Word)) {}
        }
        let Ok(operation) = std::env::var("CHEBY_RT_TEST_HANDLE") else {
            return;
        };
        let finalized = Arc::new(AtomicUsize::new(0));
        let word = counted(HandleKind::Sender, &finalized, Vec::new());
        // SAFETY: deliberately not: each read is wrong, which debug builds
        // must catch before the payload is touched.
        unsafe {
            match operation.as_str() {
                "kind" => {
                    let _ = payload::<Counted>(word, HandleKind::Receiver);
                }
                "type" => {
                    let _ = payload::<Other>(word, HandleKind::Sender);
                }
                _ => {}
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "starts a process")]
    fn payload_checks_its_kind_and_type() {
        if !cfg!(debug_assertions) {
            return;
        }
        for (operation, message) in [
            (
                "kind",
                "reading a `Receiver` handle reached an object of layout 40",
            ),
            (
                "type",
                "reading a `Sender` handle with the wrong payload type",
            ),
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "handles::tests::payload_check_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("CHEBY_RT_TEST_HANDLE", operation)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{operation}: the child succeeded");
            assert!(
                stderr.contains(&format!("fatal runtime error: {message}")),
                "{operation}: {stderr}"
            );
        }
    }

    /// Debug builds count the live objects of each runtime kind per
    /// domain (D-711): one per handle and selector node made, one less
    /// when it is freed, and `leaked_kinds_line` names what is left
    /// (D-784).
    #[test]
    fn live_kinds_count_each_runtime_kind() {
        let domain = Domain::new();
        let finalized = Arc::new(AtomicUsize::new(0));
        with_domain(Arc::clone(&domain), || {
            let mut words: Vec<Word> = KINDS
                .iter()
                .map(|kind| counted(*kind, &finalized, Vec::new()))
                .collect();
            let receiver = counted(HandleKind::Receiver, &finalized, Vec::new());
            let empty = selector([
                int_word(0),
                int_word(2),
                int_word(0),
                int_word(0),
                int_word(0),
            ]);
            words.push(empty);
            // Tier 3's handles (D-982), counted after `Selector`
            // (D-1208).
            for kind in [
                HandleKind::File,
                HandleKind::Listener,
                HandleKind::Connection,
            ] {
                words.push(counted(kind, &finalized, Vec::new()));
            }
            // A captured context, the ninth kind (D-1583).
            words.push(captured(0, None));
            words.push(captured(0, Some(1)));
            // `std::process`'s handles, after `Context` (D-1919).
            for kind in [HandleKind::Child, HandleKind::Reader, HandleKind::Writer] {
                words.push(counted(kind, &finalized, Vec::new()));
            }
            // `std::digest`'s `Hasher`, after `Writer` (D-2133).
            words.push(counted(HandleKind::Hasher, &finalized, Vec::new()));
            // `std::seq`'s cells, after `Hasher` (D-3285).
            words.push(counted(HandleKind::Seq, &finalized, Vec::new()));
            let expected = if cfg!(debug_assertions) {
                [1, 2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1]
            } else {
                [0; 14]
            };
            assert_eq!(domain.live_kinds(), expected);
            let line = alloc::leaked_kinds_line(domain.live_kinds(), domain.live_objects());
            if cfg!(debug_assertions) {
                assert_eq!(
                    line.as_deref(),
                    Some(
                        "note: leaked 1 <Sender>, 2 <Receiver>, 1 <Fiber>, 1 <Scope>, \
                         1 <Selector>, 1 <File>, 1 <Listener>, 1 <Connection>, 2 <Context>, \
                         1 <Child>, 1 <Reader>, 1 <Writer>, 1 <Hasher>, 1 <Seq>"
                    )
                );
            } else {
                assert_eq!(line, None);
            }
            release(words);
            let other = string("other");
            if cfg!(debug_assertions) {
                assert_eq!(
                    domain.live_kinds(),
                    [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
                );
                assert_eq!(
                    alloc::leaked_kinds_line(domain.live_kinds(), domain.live_objects()).as_deref(),
                    Some("note: leaked 1 <Receiver>, and 1 object of other kinds")
                );
            }
            release([receiver, other]);
        });
        assert_eq!(domain.live_kinds(), [0; 14]);
        assert_eq!(domain.live_objects(), 0);
        assert_eq!(alloc::leaked_kinds_line(domain.live_kinds(), 0), None);
    }

    /// A one-entry bindings map, a key identity to `"value"`, owned.
    fn map_of_one() -> Word {
        let key = tuple(&[
            crate::values::u64_word(1),
            string("app::k"),
            string("String"),
        ]);
        let value = string("value");
        // SAFETY: the empty map and live words, borrowed; the result is
        // owned.
        let map = unsafe { crate::hamt::bindings::bind(0, key, value) };
        release([key, value]);
        map
    }

    /// D-1566, D-1574: a captured context gives back what it was made
    /// with, holds its own reference to the map, visits only the map as a
    /// child, and frees the map with its last reference.
    #[test]
    fn captured_contexts_hold_their_map_and_stream() {
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            let empty = captured(0, None);
            // SAFETY: a live captured context.
            assert_eq!(unsafe { context_parts(empty) }, (0, None));
            let map = map_of_one();
            // SAFETY: a live captured context.
            let word = unsafe { new_context(map, Some(u64::MAX)) };
            // SAFETY: a live map.
            let held = unsafe { rc::count_of(map) };
            assert_eq!(held, Some(2), "the context's own reference");
            // SAFETY: a live captured context.
            assert_eq!(unsafe { context_parts(word) }, (map, Some(u64::MAX)));
            let mut children = Vec::new();
            // SAFETY: a live object.
            unsafe { alloc::for_each_child(word, &mut |child| children.push(child)) };
            assert_eq!(children, [map]);
            // A stream state that looks like a pointer is never followed.
            let raw = captured(0, Some(0x1000));
            // SAFETY: a live captured context.
            assert_eq!(unsafe { context_parts(raw) }, (0, Some(0x1000)));
            release([map, raw, empty]);
            // The context's reference keeps the map alive.
            // SAFETY: a live map.
            assert_eq!(unsafe { rc::count_of(map) }, Some(1));
            release([word]);
        });
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }

    /// D-1566, D-072: a captured context sent through `mark_shared` (as a
    /// channel's send does) marks its map and the map's values shared, and
    /// its last reference, dropped on another thread, frees them all.
    #[test]
    fn a_shared_captured_context_shares_its_map() {
        let domain = Domain::new();
        let word = with_domain(Arc::clone(&domain), || {
            let map = map_of_one();
            let word = captured(map, Some(3));
            // SAFETY: a live value only this thread uses.
            unsafe { rc::mark_shared(word) };
            // SAFETY: live objects.
            unsafe {
                assert_eq!(rc::count_of(word), Some(-1));
                assert_eq!(rc::count_of(map), Some(-1));
            }
            word
        });
        let domain_of_thread = Arc::clone(&domain);
        std::thread::spawn(move || {
            with_domain(domain_of_thread, || release([word]));
        })
        .join()
        .unwrap();
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }

    /// D-1566, D-1600: a captured context is a handle, so a constant whose
    /// value held one would be E0081's ``a `Context` ``; no program reaches
    /// that, since making one is E0077 in a constant (D-1045).
    #[test]
    fn a_captured_context_is_undescribed_in_a_constant() {
        let domain = Domain::new();
        with_domain(Arc::clone(&domain), || {
            let word = tuple(&[int_word(1), captured(0, None)]);
            // SAFETY: a live value.
            let found = unsafe { crate::consteval::find_undescribed(word) };
            assert_eq!(found.as_deref(), Some("a `Context`"));
            release([word]);
        });
        assert_eq!((domain.live_objects(), domain.live_bytes()), (0, 0));
    }
}
