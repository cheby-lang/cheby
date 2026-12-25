# cheby_rt_exe

The runtime archive of executables (D-928). Built only as a staticlib, `libcheby_rt_exe.a`, on Windows `cheby_rt_exe.lib`, it is `cheby_runtime` with mimalloc as Rust's global allocator (D-890), which `cheby build` links into every executable (D-929).

## Place in the pipeline

`cheby_rt_exe` depends on `cheby_runtime` and the external `libmimalloc-sys` crate, mimalloc's C API, and no crate depends on it. Its `src/lib.rs` holds the module `global` and three items, and nothing else:

- `#[global_allocator] static GLOBAL: global::Mimalloc`, outside builds with `--cfg cheby_sanitize`, which keep the system allocator that the sanitizers intercept (D-721, D-875). A staticlib fixes its allocator at its own link, and `cheby_cli` already declares one for the `cheby` binary, so the executables' allocator needs this crate root of its own. `src/global.rs` defines `Mimalloc`, and `cheby_cli` includes the same file by path, so `cheby run` and executables allocate through the same code. A request aligned to at most a word, which is every runtime object, calls `mi_malloc`, `mi_zalloc` or `mi_realloc`; only a larger alignment calls the `_aligned` functions, whose fast path ends at 1 KiB and which over-allocate above it.
- `pub use cheby_runtime;`, so every symbol the runtime exports is in the archive.
- The entry symbol `cheby_rt_main`, which the program object's C `main` calls (D-925, D-2142). It registers `global::collect`, mimalloc's `mi_collect(true)`, with `cheby_runtime::alloc::set_idle_collect`, so that a worker that has not been busy for a second gives memory back to the system (D-2141), and calls `cheby_runtime::rt_main::cheby_rt_main`. A sanitizer build registers nothing. `cheby_cli` registers the same function at the start of `main`.

Everything else an executable needs from the runtime lives in `cheby_runtime`, so the runtime ID covers it (D-930): the work of `cheby_rt_main`, the image format and `image::install` (D-919, D-920), and the data symbol `cheby_rt_id$<hex>` that ties the archive to the compiler that links it.

## Building

`cargo build -p cheby_rt_exe --locked` writes `target/debug/libcheby_rt_exe.a`, and `--release` writes `target/release/libcheby_rt_exe.a`, next to the `cheby` binary of the same profile, where `cheby build` looks for it (D-929). The archive has the profile of the toolchain: a debug archive keeps the leak check, poisoning and guard pages (D-926). A nextest run does not rebuild it; `cargo build` does.

## Tests

`src/global.rs` checks that blocks of sizes around mimalloc's limits are aligned, keep their bytes through a `realloc` and come zeroed from `alloc_zeroed`, for alignments from 1 to 4096 bytes.

`tests/archive.rs` reads the archive from the profile directory of its own target directory with the `object` crate and checks that every name `cheby_runtime::symbols()` returns, `cheby_rt_main` and `abi::sym::RUNTIME_ID_SYMBOL` are defined global symbols of it (D-932, D-930). A missing or stale archive fails the test with a message that names `cargo build -p cheby_rt_exe`; it never skips (D-929). On Windows it also checks that the archive takes nothing from a C runtime's DLL or the C++ library (D-3161).

## Read more

- [`docs/plan/architecture.md`](../../docs/plan/architecture.md) §1, the repository layout, and §3, the runtime.
- [`crates/cheby_runtime/README.md`](../cheby_runtime/README.md) and [`crates/README.md`](../README.md) for the whole crate graph.
