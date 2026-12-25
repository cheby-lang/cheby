//! The switch for Windows on aarch64 (D-676).
//!
//! A suspended context is 192 bytes at its saved stack pointer, laid out
//! as [`switch`] stores them:
//!
//! ```text
//! sp + 184  the thread block's GuaranteedStackBytes
//! sp + 176  its DeallocationStack
//! sp + 168  its StackLimit
//! sp + 160  its StackBase
//! sp + 144  x29 (frame pointer), x30 (link register: where to resume)
//! sp + 128  x27, x28
//! sp + 112  x25, x26
//! sp +  96  x23, x24
//! sp +  80  x21, x22
//! sp +  64  x19, x20
//! sp +  48  d14, d15
//! sp +  32  d12, d13
//! sp +  16  d10, d11
//! sp +   0  d8,  d9
//! ```
//!
//! The four fields of the thread environment block, which x18 points to,
//! describe the stack that runs, so they travel with the context, as on
//! x86-64: Windows reads them when a guard page is touched, `__chkstk`
//! reads them in every large Rust frame, and the dispatcher of exceptions,
//! which carries Rust panics, checks each frame against them.

use std::ffi::c_void;

use super::{Saved, StackSlot, checked_top};

/// The switch exists here.
pub const SUPPORTED: bool = true;

/// A fresh context as [`switch`] restores it: zero in every register
/// but the ones [`fiber_entry`] reads.
#[repr(C)]
struct InitialFrame {
    /// d8 to d15.
    d8_d15: [u64; 8],
    /// x19: the argument of `start`.
    x19: *mut c_void,
    /// x20: `start`.
    x20: unsafe extern "C" fn(*mut c_void) -> !,
    /// x21 to x28.
    x21_x28: [u64; 8],
    /// x29: a null frame pointer.
    x29: u64,
    /// x30: where the first switch returns to.
    x30: unsafe extern "C" fn() -> !,
    /// `StackBase`: the end of the slot.
    stack_base: usize,
    /// `StackLimit`: the lowest committed page.
    stack_limit: usize,
    /// `DeallocationStack`: the lowest address the stack may grow to.
    deallocation_stack: usize,
    /// `GuaranteedStackBytes`.
    guaranteed: u64,
}

const _: () = assert!(size_of::<InitialFrame>() == 192);
const _: () = assert!(std::mem::offset_of!(InitialFrame, stack_base) == 160);

/// Lays out a frame just below `stack_top` (aligned down to 16) in
/// `slot`, so that the first [`switch`] to the returned context calls
/// `start(arg)` with a null return address and frame pointer, on a stack
/// that the thread block describes as this slot's.
///
/// # Safety
///
/// `stack_top` lies in `slot`, above its hard limit, and nothing else uses
/// the memory below it until the context ends; `start` never returns and
/// may assume only what `arg` promises. A `stack_top` outside the slot
/// ends the process.
pub unsafe fn prepare(
    slot: &StackSlot,
    stack_top: usize,
    start: unsafe extern "C" fn(*mut c_void) -> !,
    arg: *mut c_void,
) -> Saved {
    let top = checked_top(slot, stack_top);
    let frame = top.wrapping_sub(size_of::<InitialFrame>());
    let pointer = std::ptr::with_exposed_provenance_mut::<InitialFrame>(frame);
    // SAFETY: `frame` is 16-aligned and its 192 bytes lie in the slot below
    // `stack_top` (checked above), in the pages a slot has from the start,
    // which the caller gives to this context. The slot's region was reserved
    // with its provenance exposed.
    unsafe {
        pointer.write(InitialFrame {
            d8_d15: [0; 8],
            x19: arg,
            x20: start,
            x21_x28: [0; 8],
            x29: 0,
            x30: fiber_entry,
            stack_base: slot.top(),
            stack_limit: slot.committed_bottom(),
            deallocation_stack: slot.usable_bottom(),
            guaranteed: 0,
        });
    }
    Saved(frame)
}

/// The `StackLimit` that `saved` holds: how low its stack is committed
/// (D-3146).
///
/// # Safety
///
/// `saved` is a context saved by [`switch`] or made by [`prepare`], whose
/// stack is still mapped and not running.
pub(crate) unsafe fn stack_limit(saved: &Saved) -> usize {
    let frame = std::ptr::with_exposed_provenance::<InitialFrame>(saved.0);
    // SAFETY: a context has the fields of `InitialFrame` (forwarded from the
    // caller).
    unsafe { (&raw const (*frame).stack_limit).read() }
}

/// Saves the current context into `*from`, resumes `to`, and returns the
/// message word of whoever switches back to this context.
///
/// Register contract (AAPCS64, called from Rust only): on entry x0 is
/// `from`, x1 is `to`'s stack pointer and x2 is `msg`. It stores x19 to
/// x28, x29, x30, d8 to d15 and the thread block's four fields of the stack
/// in 192 bytes below sp, writes sp to `*from`, sets sp to `to`, loads the
/// same from there, and returns to the loaded x30 with x0 = `msg`. It
/// clobbers x9 and x10 and, as any call does, every caller-saved register.
/// x18 holds the thread block and is only read: the thread does not change.
///
/// Between the new sp and the last field the thread block does not describe
/// the stack. Nothing there faults or raises: the pages of a saved context
/// were written.
///
/// # Safety
///
/// `from` is valid for a write of a `Saved` and stays valid until the
/// context saved there is resumed; `to` is a context saved by `switch` or
/// made by [`prepare`], whose stack is still mapped and not running. No
/// lock guard, borrow or thread-local pointer the caller holds may be used
/// by the code `to` runs (I-5).
#[unsafe(naked)]
pub unsafe extern "C" fn switch(from: *mut Saved, to: Saved, msg: usize) -> usize {
    core::arch::naked_asm!(
        "sub sp, sp, #192",
        "stp d8, d9, [sp, #0]",
        "stp d10, d11, [sp, #16]",
        "stp d12, d13, [sp, #32]",
        "stp d14, d15, [sp, #48]",
        "stp x19, x20, [sp, #64]",
        "stp x21, x22, [sp, #80]",
        "stp x23, x24, [sp, #96]",
        "stp x25, x26, [sp, #112]",
        "stp x27, x28, [sp, #128]",
        "stp x29, x30, [sp, #144]",
        "ldp x9, x10, [x18, #0x08]",
        "stp x9, x10, [sp, #160]",
        "ldr x9, [x18, #0x1478]",
        "ldr w10, [x18, #0x1748]",
        "stp x9, x10, [sp, #176]",
        // Publish this context and move to the other one.
        "mov x9, sp",
        "str x9, [x0]",
        "mov sp, x1",
        "ldp x9, x10, [sp, #160]",
        "stp x9, x10, [x18, #0x08]",
        "ldp x9, x10, [sp, #176]",
        "str x9, [x18, #0x1478]",
        "str w10, [x18, #0x1748]",
        "ldp d8, d9, [sp, #0]",
        "ldp d10, d11, [sp, #16]",
        "ldp d12, d13, [sp, #32]",
        "ldp d14, d15, [sp, #48]",
        "ldp x19, x20, [sp, #64]",
        "ldp x21, x22, [sp, #80]",
        "ldp x23, x24, [sp, #96]",
        "ldp x25, x26, [sp, #112]",
        "ldp x27, x28, [sp, #128]",
        "ldp x29, x30, [sp, #144]",
        "add sp, sp, #192",
        "mov x0, x2",
        "ret",
    )
}

/// Where the first switch to a fresh context returns to.
///
/// Register contract: entered by `ret` from [`switch`] with sp at the
/// prepared stack top (16-aligned), x19 = `arg`, x20 = `start`, x29 = 0;
/// x0 holds the dropped first message. It sets x0 = `arg`, x30 = 0 and
/// branches to `start` through x16. The null link register ends
/// frame-pointer walks and Windows's own. `start` never returns; if it did,
/// x30 = 0 would fault.
///
/// # Safety
///
/// Only [`switch`] enters it, through a frame made by [`prepare`].
#[unsafe(naked)]
unsafe extern "C" fn fiber_entry() -> ! {
    core::arch::naked_asm!(
        "mov x0, x19",
        "mov x16, x20",
        "mov x29, xzr",
        "mov x30, xzr",
        "br x16",
        "brk #0xc4eb",
    )
}
