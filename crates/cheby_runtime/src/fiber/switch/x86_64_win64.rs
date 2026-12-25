//! The switch for the x86-64 Windows ABI (D-676).
//!
//! A suspended context is 264 bytes at its saved stack pointer, laid out
//! as [`switch`] stores them:
//!
//! ```text
//! rsp + 264  return address (where to resume)
//! rsp + 256  rbp
//! rsp + 248  rbx
//! rsp + 240  rdi
//! rsp + 232  rsi
//! rsp + 224  r12
//! rsp + 216  r13
//! rsp + 208  r14
//! rsp + 200  r15
//! rsp + 192  padding
//! rsp + 184  the thread block's GuaranteedStackBytes
//! rsp + 176  its DeallocationStack
//! rsp + 168  its StackLimit
//! rsp + 160  its StackBase
//! rsp +   0  xmm6 to xmm15
//! ```
//!
//! The four fields of the thread environment block describe the stack that
//! runs, so they travel with the context. Windows reads them when a guard
//! page is touched, `__chkstk` reads them in every large Rust frame, and
//! the dispatcher of exceptions, which carries Rust panics, checks each
//! frame against them.

use std::ffi::c_void;

use super::{Saved, StackSlot, checked_top};

/// The switch exists here.
pub const SUPPORTED: bool = true;

/// A fresh context as [`switch`] restores it, followed by what `start`
/// sees above its stack pointer.
#[repr(C, align(16))]
struct InitialFrame {
    /// xmm6 to xmm15.
    xmm: [[u64; 2]; 10],
    /// `StackBase`: the end of the slot.
    stack_base: usize,
    /// `StackLimit`: the lowest committed page.
    stack_limit: usize,
    /// `DeallocationStack`: the lowest address the stack may grow to.
    deallocation_stack: usize,
    /// `GuaranteedStackBytes`.
    guaranteed: u64,
    padding: u64,
    /// r15, r14, r13.
    r15_r13: [u64; 3],
    /// r12: the argument of `start`.
    r12: *mut c_void,
    /// rsi, rdi.
    rsi_rdi: [u64; 2],
    /// rbx: `start`.
    rbx: unsafe extern "C" fn(*mut c_void) -> !,
    /// rbp: a null frame pointer.
    rbp: u64,
    /// Where the first switch returns to.
    entry: unsafe extern "C" fn() -> !,
    /// The 32 bytes above its return address that `start` may write its
    /// arguments to.
    home: [u64; 4],
}

const _: () = assert!(size_of::<InitialFrame>() == 304);
const _: () = assert!(std::mem::offset_of!(InitialFrame, entry) == 264);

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
    // SAFETY: `frame` is 16-aligned and its 304 bytes lie in the slot below
    // `stack_top` (checked above), in the pages a slot has from the start,
    // which the caller gives to this context. The slot's region was reserved
    // with its provenance exposed.
    unsafe {
        pointer.write(InitialFrame {
            xmm: [[0; 2]; 10],
            stack_base: slot.top(),
            stack_limit: slot.committed_bottom(),
            deallocation_stack: slot.usable_bottom(),
            guaranteed: 0,
            padding: 0,
            r15_r13: [0; 3],
            r12: arg,
            rsi_rdi: [0; 2],
            rbx: start,
            rbp: 0,
            entry: fiber_entry,
            home: [0; 4],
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
    // SAFETY: a context starts with the fields of `InitialFrame` up to its
    // return address (forwarded from the caller).
    unsafe { (&raw const (*frame).stack_limit).read() }
}

/// Saves the current context into `*from`, resumes `to`, and returns the
/// message word of whoever switches back to this context.
///
/// Register contract (Windows x64, called from Rust only): rcx is `from`,
/// rdx is `to`'s stack pointer and r8 is `msg`. It pushes rbp, rbx, rdi,
/// rsi and r12 to r15, stores xmm6 to xmm15 and the thread block's four
/// fields of the stack below them, writes rsp to `*from`, sets rsp to
/// `to`, loads the same from there, and returns to the address above with
/// rax = `msg`. r9 holds the thread block, which stays the same across the
/// switch: the thread does not change. MXCSR and the x87 control word are
/// not saved: Cheby never changes them.
///
/// Between the new rsp and the last field the thread block does not
/// describe the stack. Nothing there faults or raises: the pages of a saved
/// context were written.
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
        "push rbp",
        "push rbx",
        "push rdi",
        "push rsi",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 200",
        "movaps [rsp], xmm6",
        "movaps [rsp + 16], xmm7",
        "movaps [rsp + 32], xmm8",
        "movaps [rsp + 48], xmm9",
        "movaps [rsp + 64], xmm10",
        "movaps [rsp + 80], xmm11",
        "movaps [rsp + 96], xmm12",
        "movaps [rsp + 112], xmm13",
        "movaps [rsp + 128], xmm14",
        "movaps [rsp + 144], xmm15",
        "mov r9, gs:[0x30]",
        "mov rax, [r9 + 0x08]",
        "mov [rsp + 160], rax",
        "mov rax, [r9 + 0x10]",
        "mov [rsp + 168], rax",
        "mov rax, [r9 + 0x1478]",
        "mov [rsp + 176], rax",
        "mov eax, [r9 + 0x1748]",
        "mov [rsp + 184], rax",
        // Publish this context and move to the other one.
        "mov [rcx], rsp",
        "mov rsp, rdx",
        "mov rax, [rsp + 160]",
        "mov [r9 + 0x08], rax",
        "mov rax, [rsp + 168]",
        "mov [r9 + 0x10], rax",
        "mov rax, [rsp + 176]",
        "mov [r9 + 0x1478], rax",
        "mov eax, [rsp + 184]",
        "mov [r9 + 0x1748], eax",
        "movaps xmm6, [rsp]",
        "movaps xmm7, [rsp + 16]",
        "movaps xmm8, [rsp + 32]",
        "movaps xmm9, [rsp + 48]",
        "movaps xmm10, [rsp + 64]",
        "movaps xmm11, [rsp + 80]",
        "movaps xmm12, [rsp + 96]",
        "movaps xmm13, [rsp + 112]",
        "movaps xmm14, [rsp + 128]",
        "movaps xmm15, [rsp + 144]",
        "add rsp, 200",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rsi",
        "pop rdi",
        "pop rbx",
        "pop rbp",
        "mov rax, r8",
        "ret",
    )
}

/// Where the first switch to a fresh context returns to.
///
/// Register contract: entered by `ret` from [`switch`] with rsp 16-aligned
/// at `InitialFrame::home`, r12 = `arg`, rbx = `start`, rbp = 0; rax holds
/// the dropped first message. It sets rcx = `arg`, pushes a null return
/// address and jumps to `start`, which sees the stack as after a call. The
/// null address ends frame-pointer walks and Windows's own. `start` never
/// returns; if it did, it would return to address 0 and fault.
///
/// # Safety
///
/// Only [`switch`] enters it, through a frame made by [`prepare`].
#[unsafe(naked)]
unsafe extern "C" fn fiber_entry() -> ! {
    core::arch::naked_asm!("mov rcx, r12", "xor ebp, ebp", "push rbp", "jmp rbx", "ud2",)
}
