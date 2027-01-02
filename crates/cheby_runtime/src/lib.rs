//! Native runtime: memory, kernels, generic operations, panics, fibers.
//! Built as an rlib for the JIT and a staticlib for AOT.
//!
//! - [`abi`]: the contract with code generation (header encoding, tagged
//!   integers, layout ids, string layout, context offsets, exit statuses,
//!   panic kinds, symbol names). No statics, no dependencies.
//! - Memory: [`alloc`] (allocation, iterative free, accounting domains,
//!   poisoning), [`rc`] (`dup`/`drop`, uniqueness), [`object`] (headers and
//!   static objects), [`layout`] (the global layout table and
//!   runtime-defined kinds).
//! - Values: [`values`] (building and reading uniform words), [`string`]
//!   (`String` and `Bytes` objects), [`generic`] (structural equality,
//!   hashing and debug text), [`desc`] (type descriptors and the builtin
//!   nominal descriptors).
//! - Running code: [`panic`](mod@panic), [`ctx`] (the fiber control
//!   block and interrupt reasons, D-685, D-688), [`entry`] (entries, the
//!   current entry, exit statuses), [`sched`] (the M:N scheduler: one
//!   [`Runtime`] per host run, its workers, run queues and monitor,
//!   D-689, D-690), [`callback`] (kernels calling
//!   closures), [`consteval`] (constant evaluation's runtime side),
//!   [`stats`] (counters of allocations and in-place updates), the private
//!   `tls` (every thread-local of the crate, D-686), `unwind` (unwinding
//!   by the return flag, D-733), the private `fiber_ops`
//!   (scopes, fibers and channels), the private `context` (a fiber's
//!   context bindings, D-1571, D-1573, whose kernels `std::context`
//!   declares) and the private `pool` (the blocking pool, D-2654, whose
//!   fiber side is `sched::blocking`).
//! - Kernels, by std module: [`io`], and the private modules `num`, `list`,
//!   `text`, `bytes`, `env`, `random` (D-656), `runtime_info` (`std::runtime`,
//!   D-657), `net` (`std::net`'s sockets on the poller, D-984), `option`
//!   (`std::option`'s `panic_at`, D-1647) and [`hamt`], each registering its symbols in [`mod@symbols`] (plan
//!   §4.3.3).
//! - [`property`]: the case object, the numbering and the session record of
//!   property tests (D-1830, D-1964, D-1986), whose private kernels
//!   `std::property` declares.
//!
//! Every C-ABI entry point is `extern "C"`, so an internal Rust panic
//! aborts rather than unwinding through JIT frames.

pub mod abi;
pub mod alloc;
mod backtrace;
#[cfg(test)]
mod backtrace_tests;
mod bigint;
mod bytes;
#[doc(hidden)]
pub mod c_library;
pub mod callback;
pub mod capture;
pub mod consteval;
mod context;
#[cfg(test)]
mod context_tests;
pub mod ctx;
pub mod desc;
mod digest;
pub mod entry;
mod env;
pub mod ffi;
mod ffi_pool;
pub mod fiber;
pub(crate) mod fiber_ops;
pub mod file;
pub mod generic;
#[doc(hidden)]
pub mod hamt;
pub(crate) mod handles;
mod helpers;
mod http;
pub mod image;
#[cfg(test)]
mod image_tests;
pub mod io;
#[cfg(test)]
mod kernels_reading_tests;
pub mod layout;
#[doc(hidden)]
pub mod list;
pub mod locate;
#[cfg(test)]
mod locate_tests;
mod log;
mod net;
mod net_tls;
mod num;
pub mod object;
mod option;
pub mod panic;
mod pool;
pub mod process;
#[cfg(test)]
mod process_tests;
pub mod property;
mod random;
pub mod rc;
mod regex;
pub mod reuse;
#[cfg(any(unix, windows))]
pub mod rt_main;
#[cfg(test)]
mod rt_main_tests;
mod runtime_id;
#[cfg(test)]
mod runtime_id_tests;
mod runtime_info;
pub mod sched;
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
mod seh;
#[cfg(all(test, windows))]
mod seh_tests;
mod seq;
pub mod stats;
pub mod string;
mod symbols;
#[cfg(test)]
mod test_child;
mod text;
mod time;
#[cfg(test)]
mod time_tests;
mod tls;
#[doc(hidden)]
pub mod unwind;
pub mod values;

pub use alloc::{LEAK_CHECK_ENABLED, live_objects};
pub use ctx::ExecCtx;
pub use entry::{
    Callbacks, ConstEvalLimits, EntryConfig, EntryFn, EntryMode, EntryOutcome, RunConfig,
    RuntimeError, run_entry, run_main,
};
pub use layout::{FieldInfo, FieldKind, LayoutError, LayoutInfo, LayoutKind};
pub use panic::PanicReport;
pub use sched::{
    CodeToken, DetachedGroup, RootDone, RootHandle, Runtime, RuntimeConfig, TeardownReport,
};
pub use symbols::{complete_modules, symbols};
