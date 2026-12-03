//! The runtime archive of executables (D-928): `cheby_runtime` with
//! mimalloc as the global allocator (D-890), built as the staticlib
//! `libcheby_rt_exe.a` that `cheby build` links (D-929). Besides the
//! allocator it holds only the entry symbol `cheby_rt_main`, which
//! registers mimalloc's collect with the runtime for idle workers
//! (D-2141) and calls `cheby_runtime::rt_main::cheby_rt_main` (D-2142). The entry's
//! work, the image installer and the image format live in
//! `cheby_runtime`, so the runtime ID covers them (D-930).

#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
mod global;

/// The global allocator of executables, as `cheby_cli` sets it for
/// `cheby run` (D-890). Sanitizer builds keep the system allocator, which
/// the sanitizers intercept (D-721, D-875).
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
#[global_allocator]
static GLOBAL: global::Mimalloc = global::Mimalloc;
// Sanitizer builds still depend on mimalloc; this keeps cargo's
// `unused_dependencies` lint quiet in them.
#[cfg(any(cheby_sanitize = "address", cheby_sanitize = "thread"))]
use libmimalloc_sys as _;
// `global.rs` is also `cheby_cli`'s, which registers `collect` on every
// system. Here only the entry symbol does, and Windows has none until M6
// (D-935). This names the function there, so the dead-code lint passes.
#[cfg(not(unix))]
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
const _: fn() = global::collect;

/// Every exported symbol of the runtime, so the archive holds them all.
pub use cheby_runtime;

/// The entry of an executable (D-925, D-2142): the program object's C
/// `main` returns `cheby_rt_main(argc, argv, &cb$image)`. It registers
/// mimalloc's collect for idle workers (D-2141), which a sanitizer build,
/// on the system allocator, does not, then runs
/// [`cheby_runtime::rt_main::cheby_rt_main`] and returns its status.
///
/// # Safety
///
/// As for [`cheby_runtime::rt_main::cheby_rt_main`].
#[cfg(unix)]
#[unsafe(no_mangle)]
#[expect(clippy::similar_names, reason = "C's names for `main`'s parameters")]
pub unsafe extern "C" fn cheby_rt_main(
    argc: std::ffi::c_int,
    argv: *const *const std::ffi::c_char,
    image: *const cheby_runtime::image::ProgramImage,
) -> std::ffi::c_int {
    #[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
    cheby_runtime::alloc::set_idle_collect(global::collect);
    // SAFETY: forwarded from the caller.
    unsafe { cheby_runtime::rt_main::cheby_rt_main(argc, argv, image) }
}
