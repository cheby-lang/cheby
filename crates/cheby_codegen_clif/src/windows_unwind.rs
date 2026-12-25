//! The unwind data of generated code for Windows (D-3210): what
//! `.xdata` holds for a function, from which the system and its debuggers
//! find the caller of a frame.
//!
//! Cheby frames unwind by return flags (D-733), so no other target has
//! such data. Windows finds a caller only through it, for a debugger's
//! backtrace as for a profiler's and for an exception that foreign code
//! raises. The target's ISA has `unwind_info` on, which changes no byte of
//! the code ([`crate::isa::flags_with`]): Cranelift then notes what each
//! instruction of a prologue does, and [`windows_unwind`] writes the notes
//! in the form of the architecture. It depends on the target alone, never on
//! the host that compiles.
//!
//! - On x86-64 it is an `UNWIND_INFO` with `rbp` as the frame register.
//! - On aarch64 it is an `.xdata` record without epilogs: its header, which
//!   holds the function's length, and the codes, ended by `end` and padded
//!   with `nop`.
//!
//! A function without a frame has none, which Windows takes for a leaf: its
//! return address is on top of the stack, or in the link register. Two
//! functions that the forms cannot describe have none either, a prologue
//! of more than 255 bytes on x86-64 and more than 1 MiB of code on aarch64.

use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::{UnwindInfo, UnwindInfoKind, UnwindInst};
use cranelift_codegen::{CompiledCode, isa::unwind::winarm64};

/// The largest area for stack arguments that Cranelift describes on
/// aarch64: it panics on a larger one.
const MAX_ARGUMENTS: u32 = 2040;

/// The unwind data of `code`, compiled for `isa` (module documentation):
/// empty for a target other than Windows and for a function without any.
#[must_use]
pub fn windows_unwind(isa: &dyn TargetIsa, code: &CompiledCode) -> Vec<u8> {
    let notes = code.buffer.unwind_info();
    if !isa.flags().unwind_info() || notes.is_empty() {
        return Vec::new();
    }
    let moved_arguments = notes
        .iter()
        .take_while(|(_, note)| !matches!(note, UnwindInst::DefineNewFrame { .. }))
        .any(|(_, note)| matches!(note, UnwindInst::StackAlloc { size } if size > &MAX_ARGUMENTS));
    if moved_arguments {
        return Vec::new();
    }
    // The one error is a prologue that is too long (module documentation).
    let info = code.create_unwind_info_of_kind(isa, UnwindInfoKind::Windows);
    match info {
        Ok(Some(UnwindInfo::WindowsX64(info))) => {
            let mut out = vec![0; info.emit_size()];
            info.emit(&mut out);
            out
        }
        Ok(Some(UnwindInfo::WindowsArm64(info))) => {
            arm64(&info, code.buffer.data().len()).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// The `.xdata` record of a function of `len` bytes on aarch64, or `None`
/// when it is too long for one.
fn arm64(info: &winarm64::UnwindInfo, len: usize) -> Option<Vec<u8>> {
    const END: u8 = 0xe4;
    const NOP: u8 = 0xe3;
    let mut codes = vec![0; usize::from(info.code_words()).checked_mul(4)?];
    info.emit(&mut codes);
    codes.truncate(codes_len(&codes));
    codes.push(END);
    while !codes.len().is_multiple_of(4) {
        codes.push(NOP);
    }
    let words = u32::try_from(codes.len() / 4).ok().filter(|&n| n < 32)?;
    let instructions = u32::try_from(len / 4).ok().filter(|&n| n < 1 << 18)?;
    let mut out = (instructions | words << 27).to_le_bytes().to_vec();
    out.extend(codes);
    Some(out)
}

/// The length of the unwind codes at the start of `codes`, which Cranelift
/// pads with zeros. A code's first byte says how long it is, and 0 begins
/// an allocation of no bytes, which Cranelift never writes. The unwinder
/// counts the codes to find how far a prologue has run, so padding before
/// `end` would put it off.
fn codes_len(codes: &[u8]) -> usize {
    let mut at = 0_usize;
    while let Some(&first) = codes.get(at) {
        let len = match first {
            0 => break,
            0xc0..=0xdf | 0xe2 => 2,
            0xe0 => 4,
            _ => 1,
        };
        at = at.saturating_add(len);
    }
    at.min(codes.len())
}
