//! Calling Cheby closures from kernels (D-526, kernel-reentry).
//!
//! Kernels take no `ctx` (D-453). A kernel that must call a closure, such
//! as `map::upsert` or a caller of `@std_hooks` (D-484), calls [`call`],
//! which reaches the closure through the running entry's trampoline of the
//! right arity (`cb$tramp$<n>`, C ABI: `u64 (ctx*, u64 closure, u64 a0,
//! …)`) with the entry's context.
//!
//! A panic inside the closure: the trampoline is a catch point (D-699)
//! that returns while the fiber unwinds; [`call`] then rethrows the
//! `ChebyUnwind` marker, so the kernel's own frames unwind with their
//! `Drop`s to the kernel's guard, which hands the unwinding back to
//! generated code by the return flag (D-697, D-733). A kernel must not
//! hold an owned word across the call without a drop guard (`map::upsert`
//! has one).
//!
//! While the closure runs, nothing pins the fiber to its worker: if the
//! closure parks or yields, the fiber resumes on whichever worker takes it,
//! the kernel's frames below the closure included (D-2652). So a kernel
//! that calls [`call`] keeps nothing of its thread across the call: no
//! thread-local and nothing read from one (D-686), no lock guard, and no
//! pointer into its worker's caches. What it keeps is its own: Rust values
//! on the fiber's stack, scratch buffers, which charge the fiber and not
//! the thread (`alloc::scratch`), the fiber's control block, and objects.
//! A kernel that needs the current fiber or the thread's block cache after
//! the call reads it again. Every caller is on a checked list, `AUDITED`
//! in this module's tests, which a source test compares with the crate
//! (D-2696), so a new one is read against this rule before it lands.

use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::entry;
use crate::panic::fatal;
use crate::unwind::raise::rethrow_if_unwinding;

/// The most arguments a closure called from a kernel may take (D-526).
pub const MAX_ARITY: usize = 4;

/// Calls `closure` with `args` and returns its result: the closure is
/// borrowed, the arguments are owned (given to the closure, also when it
/// panics), the result is owned. Ends the process if no entry runs on this
/// thread, if the entry has no trampoline of this arity, or if there are
/// more than four arguments. When the closure panics, it does not return:
/// it rethrows the unwinding through the caller's Rust frames to the
/// kernel's guard (module documentation).
///
/// # Safety
///
/// Called on an entry's thread whose trampolines are valid; `closure` is a
/// live closure of exactly `args.len()` parameters, and each argument is a
/// uniform word of its parameter's type.
#[must_use]
pub unsafe fn call(closure: Word, args: &[Word]) -> Word {
    // One current-fiber lookup: the trampolines come from its control
    // block (D-686, GATE1-1).
    // SAFETY: forwarded from the caller.
    unsafe { call_in(entry::current_ctx(), closure, args) }
}

/// [`call`] with the running fiber's control block, which a kernel that
/// has looked it up already passes, so the call needs no lookup of its own.
///
/// # Safety
///
/// As for [`call`], and `ctx` is what [`entry::current_ctx`] returns on
/// this thread at the call.
#[must_use]
pub(crate) unsafe fn call_in(ctx: Option<*mut ExecCtx>, closure: Word, args: &[Word]) -> Word {
    let Some(ctx) = ctx else {
        fatal(format_args!(
            "a kernel called a closure outside of any entry"
        ));
    };
    let missing = || -> ! {
        fatal(format_args!(
            "the running entry has no trampoline for a closure of {} arguments",
            args.len()
        ))
    };
    // The control block is the fiber's own, not its thread's: it stays the
    // right one when the closure parks and the fiber resumes on another
    // worker (D-2652).
    // SAFETY: `ctx` is the running fiber's control block, live while it
    // runs; the reference ends with this call.
    let fiber = unsafe { &*ctx };
    let callbacks = fiber.callbacks();
    fiber.sched.enter_callback();
    // SAFETY: the trampolines come from the entry's configuration, whose
    // ABI the host guarantees (`run_entry`'s contract); `ctx` is the running
    // entry's; the closure and arguments are as the caller guarantees.
    let result = unsafe {
        match *args {
            [] => callbacks.t0.unwrap_or_else(|| missing())(ctx, closure),
            [a0] => callbacks.t1.unwrap_or_else(|| missing())(ctx, closure, a0),
            [a0, a1] => callbacks.t2.unwrap_or_else(|| missing())(ctx, closure, a0, a1),
            [a0, a1, a2] => callbacks.t3.unwrap_or_else(|| missing())(ctx, closure, a0, a1, a2),
            [a0, a1, a2, a3] => {
                callbacks.t4.unwrap_or_else(|| missing())(ctx, closure, a0, a1, a2, a3)
            }
            _ => fatal(format_args!(
                "a kernel called a closure with {} arguments; at most {MAX_ARITY} are supported",
                args.len()
            )),
        }
    };
    fiber.sched.leave_callback();
    // The trampoline caught an unwinding (D-699) and returned 0: the
    // kernel's frames unwind to its guard (D-697).
    rethrow_if_unwinding(fiber);
    result
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::entry::{Callbacks, EntryConfig, EntryMode, EntryOutcome, run_entry};
    use crate::generic::tests::closure;
    use crate::rc;
    use crate::values;

    /// The sum of a closure's captures (tagged ints) and its arguments,
    /// read the way a trampoline would enter generated code.
    fn sum(closure: Word, args: &[Word]) -> u64 {
        // SAFETY: a live closure built by the test.
        let captures = unsafe { crate::generic::tests::captures(closure) };
        let total = captures
            .iter()
            .chain(args)
            .map(|word| abi_value(*word))
            .fold(0_i64, i64::wrapping_add);
        for arg in args {
            // SAFETY: the trampoline owns its arguments.
            unsafe { rc::drop(*arg) };
        }
        values::int_word(total)
    }

    fn abi_value(word: Word) -> i64 {
        // SAFETY: tagged or boxed ints only.
        unsafe { values::word_to_i64(word) }
    }

    unsafe extern "C" fn t0(_: *mut ExecCtx, c: u64) -> u64 {
        sum(c, &[])
    }
    unsafe extern "C" fn t1(_: *mut ExecCtx, c: u64, a0: u64) -> u64 {
        sum(c, &[a0])
    }
    unsafe extern "C" fn t2(_: *mut ExecCtx, c: u64, a0: u64, a1: u64) -> u64 {
        sum(c, &[a0, a1])
    }
    unsafe extern "C" fn t3(_: *mut ExecCtx, c: u64, a0: u64, a1: u64, a2: u64) -> u64 {
        sum(c, &[a0, a1, a2])
    }
    unsafe extern "C" fn t4(_: *mut ExecCtx, c: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
        sum(c, &[a0, a1, a2, a3])
    }

    /// A "kernel" that calls closures of every arity 0-4.
    unsafe extern "C" fn calls_every_arity(_: *mut ExecCtx) -> u64 {
        let base = closure(&[values::int_word(100)]);
        let mut total = 0_i64;
        for arity in 0..=4_i64 {
            let args: Vec<Word> = (1..=arity).map(values::int_word).collect();
            // SAFETY: on an entry's thread with every trampoline; the
            // closure is live and the arguments are given away.
            let result = unsafe { call(base, &args) };
            total = total.wrapping_add(abi_value(result));
        }
        // SAFETY: the test's reference.
        unsafe { rc::drop(base) };
        // 100 * 5 + (0 + 1 + 3 + 6 + 10)
        u64::try_from(total).unwrap_or(0)
    }

    /// Every caller of [`call`] and [`call_in`] outside this module, by
    /// file and number of calls, read against the module's rule: it keeps
    /// nothing of its thread across the call, so its frames may resume on
    /// another worker (D-2652, D-2696). A new caller is read the same way
    /// and added here, or [`the_callers_of_call_are_audited`] fails.
    ///
    /// - `generic/hooks.rs`: the `equal`, `hash` and debug hooks of D-342,
    ///   which the walks of `generic` call. The walks keep their worklists
    ///   and text in scratch buffers charged to the fiber
    ///   (`alloc::scratch::Owner::Fiber`), layouts as `&'static`
    ///   references, the hash seed as a value read before the walk, and the
    ///   caller's guard reads the running fiber again when it catches.
    /// - `hamt/kernels.rs`: `map::upsert` used as a value. It allocates
    ///   the `Some` through the fiber's control block before the call,
    ///   keeps the map's path as pointers into the map's own nodes, and
    ///   allocates nothing through `ctx` after it.
    /// - `list/heap/mod.rs`: the comparison of a heap's updates used as
    ///   values, over scratch buffers.
    /// - `list/kernels.rs`: `list::sort_with` used as a value, over
    ///   scratch buffers.
    pub(crate) const AUDITED: &[(&str, usize)] = &[
        ("generic/hooks.rs", 3),
        ("hamt/kernels.rs", 1),
        ("list/heap/mod.rs", 1),
        ("list/kernels.rs", 1),
    ];

    /// Every `.rs` file under `dir`, sorted.
    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// D-2696: the callers of `callback::call` in the crate's code, tests
    /// and comments aside, are the ones [`AUDITED`] lists.
    #[test]
    fn the_callers_of_call_are_audited() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        let mut found = Vec::new();
        for path in files {
            let relative = path
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let name = relative.rsplit('/').next().unwrap_or_default();
            if relative == "callback.rs" || name.ends_with("tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // The code before the file's test module, if any.
            let code = text
                .split("#[cfg(test)]\nmod tests {")
                .next()
                .unwrap_or_default();
            let calls = code
                .lines()
                .map(str::trim_start)
                .filter(|line| !line.starts_with("//"))
                .map(|line| {
                    line.matches("callback::call(").count()
                        + line.matches("callback::call_in(").count()
                })
                .sum::<usize>();
            if calls > 0 {
                found.push((relative, calls));
            }
        }
        let audited: Vec<(String, usize)> = AUDITED
            .iter()
            .map(|(path, calls)| ((*path).to_owned(), *calls))
            .collect();
        assert_eq!(
            found, audited,
            "a kernel calls a closure: read it against `callback`'s rule (D-2652), then list it"
        );
    }

    #[test]
    fn kernels_call_closures_through_the_entry_trampolines() {
        let config = EntryConfig {
            callbacks: Callbacks {
                t0: Some(t0),
                t1: Some(t1),
                t2: Some(t2),
                t3: Some(t3),
                t4: Some(t4),
            },
            ..EntryConfig::new(EntryMode::Test)
        };
        // SAFETY: a test thunk with the `EntryFn` ABI and static code, and
        // trampolines with their declared ABI.
        let outcome = unsafe { run_entry(calls_every_arity, &config) }.unwrap();
        assert_eq!(outcome, EntryOutcome::Returned(520));
        assert_eq!(config.domain.live_objects(), 0);
    }
}
