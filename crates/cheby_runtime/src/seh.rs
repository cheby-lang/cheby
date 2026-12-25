//! What tells Windows about the frames of the runtime's assembly stubs
//! (D-3214): directives beside the instructions, from which the assembler
//! writes a stub's unwind data. A debugger, a profiler and an exception find
//! a stub's caller through it, as through that of generated code (D-3210).
//!
//! A stub that calls its body has them. One that jumps to it needs none: it
//! leaves the return address where the caller's call put it, as a leaf does.
//! The switch between stacks and a fiber's first instructions have none
//! either, since a fiber's stack ends there. On other systems the macros give
//! the instructions alone.

/// A directive, the parts of its text joined; nothing except on Windows.
#[cfg(windows)]
macro_rules! seh {
    ($($part:expr),+) => {
        concat!($($part),+, "\n")
    };
}
#[cfg(not(windows))]
macro_rules! seh {
    ($($part:expr),+) => {
        ""
    };
}
pub(crate) use seh;

/// The start of the stub `$name` that keeps a frame record: `x29` and `x30`
/// pushed, and `x29` at them. `seh!(".seh_endproc")` ends the stub.
#[cfg(all(target_arch = "aarch64", not(miri)))]
macro_rules! open_frame_aarch64 {
    ($name:expr) => {
        concat!(
            crate::seh::seh!(".seh_proc ", $name),
            "stp x29, x30, [sp, #-16]!\n",
            crate::seh::seh!(".seh_save_fplr_x 16"),
            "mov x29, sp\n",
            crate::seh::seh!(".seh_set_fp"),
            crate::seh::seh!(".seh_endprologue"),
        )
    };
}
#[cfg(all(target_arch = "aarch64", not(miri)))]
pub(crate) use open_frame_aarch64;

/// The start of the stub `$name` that keeps a frame record: `rbp` pushed
/// below the return address, and `rbp` at it. `seh!(".seh_endproc")` ends the
/// stub.
#[cfg(all(target_arch = "x86_64", not(miri)))]
macro_rules! open_frame_x86_64 {
    ($name:expr) => {
        concat!(
            crate::seh::seh!(".seh_proc ", $name),
            "push rbp\n",
            crate::seh::seh!(".seh_pushreg rbp"),
            "mov rbp, rsp\n",
            crate::seh::seh!(".seh_setframe rbp, 0"),
            crate::seh::seh!(".seh_endprologue"),
        )
    };
}
#[cfg(all(target_arch = "x86_64", not(miri)))]
pub(crate) use open_frame_x86_64;
