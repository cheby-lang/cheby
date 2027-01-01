//! The kernels of `std::seq`: the cells of remembered elements (D-3280,
//! D-3285).
//!
//! A cell is a handle of kind 53 whose payload is a version and one Cheby
//! word, the element's state as `std/seq.cheby` declares it, behind a lock.
//! The runtime does not look into the state. `sys_state` reads both, and
//! `sys_replace` writes a new state only when the version is the one its
//! caller read, so of two fibers that start to compute an element one wins.
//! Who waits for whom, and what a panic or a cancellation leaves, is Cheby
//! code over `std::channel`.
//!
//! - **A state is shared**: another fiber may read it, so it is marked
//!   shared before it is stored, as a sent value is (D-705).
//! - **The lock is held for a few loads and stores**: no word is dropped,
//!   allocated or marked under it, and nothing raises while it is held.
//! - **A cell checks its case** (D-2055), as every handle does, when
//!   `sys_state` reads it. `sys_replace` follows such a read, so it does not
//!   check again.
//! - **`sys_replace` is called without its wrapper** (`DIRECT_KERNELS` of
//!   `cheby_mir`), so no cancellation comes between computing an element and
//!   storing it. It takes no context for that reason.
//! - **A long remembered sequence frees without recursion**: a dying cell
//!   gives its state to the free worklist (D-703).

use parking_lot::Mutex;

use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::handles::{self, HandleKind, HandlePayload};
use crate::unwind::guard::guarded;
use crate::{rc, values};

/// Appends every `std::seq` kernel symbol and its address to `out`.
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["seq"];

/// What a cell holds: how often its state was replaced, and the state, which
/// the cell owns.
struct Kept {
    version: i64,
    state: Word,
}

/// The payload of a cell.
struct Cell {
    kept: Mutex<Kept>,
}

impl HandlePayload for Cell {
    fn finalize(self, release: &mut dyn FnMut(Word)) {
        release(self.kept.into_inner().state);
    }
}

/// The context a guard gets: `None` for a null `ctx`, when the current
/// fiber is used.
fn guard_ctx(ctx: *mut ExecCtx) -> Option<*mut ExecCtx> {
    (!ctx.is_null()).then_some(ctx)
}

/// `state` with a reference of its own for a cell, marked shared (D-705).
///
/// # Safety
///
/// `state` is a live value, borrowed, and every object it reaches with a
/// positive count is confined to the calling fiber (I-1).
unsafe fn owned_state(state: Word) -> Word {
    // SAFETY: forwarded from the caller.
    unsafe {
        rc::mark_shared(state);
        rc::dup(state);
    }
    state
}

/// `seq::sys_cell`, private: a new cell that holds `state`, with version 0.
///
/// # Safety
///
/// `ctx` is null or the running fiber's context and `state` a live value,
/// borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_seq_sys_cell(ctx: *mut ExecCtx, state: Word) -> Word {
    guarded(guard_ctx(ctx), || {
        let payload = Cell {
            kept: Mutex::new(Kept {
                version: 0,
                // SAFETY: forwarded from the caller.
                state: unsafe { owned_state(state) },
            }),
        };
        // SAFETY: forwarded from the caller.
        unsafe { handles::new_handle(ctx, HandleKind::Seq, payload) }
    })
}

/// `seq::sys_state`, private: the version and the state of `cell_word`.
///
/// # Safety
///
/// `ctx` is null or the running fiber's context and `cell_word` a live cell,
/// borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_seq_sys_state(ctx: *mut ExecCtx, cell_word: Word) -> Word {
    guarded(guard_ctx(ctx), || {
        // SAFETY: forwarded from the caller; the kernel's guard is open, as
        // the check of a case needs (D-2055).
        let cell = unsafe {
            match ctx.as_ref() {
                Some(me) => handles::payload_in::<Cell>(me, cell_word, HandleKind::Seq),
                None => handles::payload::<Cell>(cell_word, HandleKind::Seq),
            }
        };
        let kept = cell.kept.lock();
        let (version, state) = (kept.version, kept.state);
        // SAFETY: the cell's state is live while the lock is held; the
        // reference taken is the tuple's.
        unsafe { rc::dup(state) };
        drop(kept);
        values::tuple(&[values::int_word(version), state])
    })
}

/// `seq::sys_replace`, private: gives `cell_word` the state `state` and the
/// next version if its version is `version`, and returns whether it did. The
/// old state is released after the lock. `_held` is the gate that must stay
/// open until afterwards: the call borrows it.
///
/// # Safety
///
/// `cell_word` is a live cell, `state` a live value and `_held` a live
/// handle, each borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_seq_sys_replace(
    cell_word: Word,
    version: i64,
    state: Word,
    _held: Word,
) -> bool {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let cell = unsafe { handles::payload::<Cell>(cell_word, HandleKind::Seq) };
        // SAFETY: forwarded from the caller.
        let state = unsafe { owned_state(state) };
        let mut kept = cell.kept.lock();
        let is_same = kept.version == version;
        let unused = if is_same {
            kept.version = version.saturating_add(1);
            std::mem::replace(&mut kept.state, state)
        } else {
            state
        };
        drop(kept);
        // SAFETY: the reference that the cell or this call had.
        unsafe { rc::drop(unused) };
        is_same
    })
}

/// One kernel: symbol, address, C parameter types and C result type.
type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// Every `std::seq` kernel.
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
fn all() -> [Entry; 3] {
    [
        (
            "cheby_seq_sys_cell",
            cheby_seq_sys_cell as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_seq_sys_state",
            cheby_seq_sys_state as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_seq_sys_replace",
            cheby_seq_sys_replace as *const u8,
            &["Word", "i64", "Word", "Word"],
            "bool",
        ),
    ]
}

/// The C signatures of the kernels, for the cross-check against `std/`
/// in `symbols.rs`.
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    all()
        .iter()
        .map(|kernel| (kernel.0, kernel.2, kernel.3))
        .collect()
}

#[cfg(test)]
#[path = "seq_tests.rs"]
mod tests;
