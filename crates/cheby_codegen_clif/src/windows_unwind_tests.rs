//! Tests of the unwind data for Windows (D-3210): the exact bytes of small
//! functions, which `llvm-readobj --unwind` reads as the comments say, and
//! none for other targets. An architecture that this build's Cranelift
//! leaves out is skipped (D-936).

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::types::I64;
use cranelift_codegen::ir::{
    AbiParam, Function, InstBuilder as _, Signature, StackSlotData, StackSlotKind, UserFuncName,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

use crate::isa;
use crate::windows_unwind::windows_unwind;

/// A function that returns its argument, and with `calls` keeps it in a slot
/// and over a call, so it has a frame and saves registers.
fn function(isa: &OwnedTargetIsa, calls: bool) -> Function {
    let mut sig = Signature::new(CallConv::Tail);
    sig.params.push(AbiParam::new(I64));
    sig.returns.push(AbiParam::new(I64));
    let mut function = Function::with_name_signature(UserFuncName::user(0, 0), sig.clone());
    let mut cx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut function, &mut cx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_all_blocks();
    let value = b.block_params(entry)[0];
    let mut result = value;
    if calls {
        let slot =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 64, 4));
        b.ins().stack_store(I64, value, slot, 0);
        let callee = b.import_signature(sig);
        let call = b.ins().call_indirect(callee, value, &[value]);
        result = b.inst_results(call)[0];
        let kept = b.ins().stack_load(I64, I64, slot, 0);
        result = b.ins().iadd(result, kept);
        result = b.ins().iadd(result, value);
    }
    b.ins().return_(&[result]);
    b.finalize(isa.frontend_config());
    function
}

fn unwind(isa: &OwnedTargetIsa, calls: bool) -> (Vec<u8>, usize) {
    let mut cx = Context::for_function(function(isa, calls));
    cx.compile(&**isa, &mut ControlPlane::default()).unwrap();
    let code = cx.compiled_code().unwrap();
    (windows_unwind(&**isa, code), code.buffer.data().len())
}

/// x86-64: version 1 without flags, the prologue's length, the number of
/// codes and the frame register, then the codes, each with its place in the
/// prologue.
// @decisions: D-3210
#[test]
fn unwind_x86_64() {
    let Ok(isa) = isa::isa_for("x86_64-pc-windows-msvc") else {
        return;
    };
    // SET_FPREG rbp, PUSH_NONVOL rbp.
    assert_eq!(unwind(&isa, false).0, [1, 4, 2, 5, 4, 3, 1, 0x50]);
    // SAVE_NONVOL of one register at 0, SET_FPREG rbp + 16, ALLOC_SMALL 16,
    // PUSH_NONVOL rbp, and a code of padding.
    let (bytes, _) = unwind(&isa, true);
    let save = bytes[5] >> 4;
    assert!(matches!(save, 3 | 12..=15), "rbx or r12 to r15: {bytes:x?}");
    assert_eq!(
        bytes,
        [
            1,
            13,
            5,
            0x15,
            13,
            save << 4 | 4,
            0,
            0,
            4,
            3,
            4,
            0x12,
            1,
            0x50,
            0,
            0
        ]
    );
}

/// aarch64: a header of the function's length and the number of words of
/// codes, then the codes from the prologue's end to its start, `end` and
/// `nop`s.
// @decisions: D-3210
#[test]
fn unwind_aarch64() {
    let Ok(isa) = isa::isa_for("aarch64-pc-windows-msvc") else {
        return;
    };
    let header =
        |len: usize, words: u32| (u32::try_from(len / 4).unwrap() | words << 27).to_le_bytes();
    let (bytes, len) = unwind(&isa, false);
    assert_eq!(bytes[..4], header(len, 1));
    // set_fp, save_fplr_x 16, end, nop.
    assert_eq!(bytes[4..], [0xe1, 0x81, 0xe4, 0xe3]);
    let (bytes, len) = unwind(&isa, true);
    assert_eq!(bytes[..4], header(len, 2));
    // alloc_s 64, save_reg_x x19 16, set_fp, save_fplr_x 16, end, nops.
    assert_eq!(bytes[4..], [4, 0xd4, 1, 0xe1, 0x81, 0xe4, 0xe3, 0xe3]);
}

/// Only Windows has the data (D-733).
// @decisions: D-3210
#[test]
fn unwind_only_on_windows() {
    let triple = if cfg!(target_arch = "aarch64") {
        "aarch64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    };
    let (bytes, _) = unwind(&isa::isa_for(triple).unwrap(), true);
    assert_eq!(bytes, [0_u8; 0]);
}
