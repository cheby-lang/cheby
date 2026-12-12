//! The kernels of `std::digest` (D-2130 to D-2136): SHA-1 and the SHA-2
//! family, HMAC over each, a constant-time comparison of bytes, and CRC32.
//!
//! - **Hashes and HMACs** come from `ring`, which the runtime links for
//!   `std::http`'s TLS (D-1011). Windows gets `ring` in M6, and until then
//!   every kernel that hashes ends the program with a fatal runtime error,
//!   as `std::net` and `std::http` do there (D-714, D-983, D-2130).
//! - **A `Hasher`** is a handle of kind 52 whose payload holds `ring`'s
//!   state behind a lock (D-2133). It is a value: `sys_update` changes the
//!   state in place only when the handle's count is one, which D-525 lets
//!   a kernel do with an argument it owns, and otherwise copies it into a
//!   new handle. `sys_finish` finishes a copy, so the hasher stays usable.
//! - **`sys_equal`** folds every byte pair into one difference, so its time
//!   depends only on the length (D-2134).
//! - **CRC32** is the reflected IEEE polynomial `0xEDB88320`, one table
//!   step per byte (D-2135).
//!
//! The kernels are effect-free and give the same bytes on every target, so
//! constant evaluation runs them (D-2136). Arguments are borrowed and
//! results owned, except the hasher that `sys_update` owns (D-187, D-525).

use std::ptr;

use parking_lot::Mutex;

use crate::abi::Word;
use crate::ctx::ExecCtx;
use crate::handles::{self, HandleKind, HandlePayload};
use crate::unwind::guard::guarded;
use crate::{rc, values};

/// Appends every `std::digest` kernel symbol and its address to `out`.
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["digest"];

/// The hashing itself, over `ring`, where the runtime links it.
#[cfg(not(windows))]
mod engine {
    use ring::{digest, hmac};

    use crate::panic::fatal;

    /// The state of a hash or an HMAC in progress.
    #[derive(Clone)]
    pub(super) enum State {
        Hash(digest::Context),
        Hmac(hmac::Context),
    }

    /// The hash algorithm of a code of `std/digest.cheby`.
    fn algorithm(code: i64) -> &'static digest::Algorithm {
        match code {
            1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            256 => &digest::SHA256,
            384 => &digest::SHA384,
            512 => &digest::SHA512,
            _ => fatal(format_args!("std::digest has no algorithm {code}")),
        }
    }

    /// The HMAC algorithm of a code of `std/digest.cheby`.
    fn hmac_algorithm(code: i64) -> hmac::Algorithm {
        match code {
            1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            256 => hmac::HMAC_SHA256,
            384 => hmac::HMAC_SHA384,
            512 => hmac::HMAC_SHA512,
            _ => fatal(format_args!("std::digest has no algorithm {code}")),
        }
    }

    pub(super) fn hash(code: i64, data: &[u8]) -> Vec<u8> {
        digest::digest(algorithm(code), data).as_ref().to_vec()
    }

    pub(super) fn hmac(code: i64, key: &[u8], data: &[u8]) -> Vec<u8> {
        let key = hmac::Key::new(hmac_algorithm(code), key);
        hmac::sign(&key, data).as_ref().to_vec()
    }

    pub(super) fn new(code: i64) -> State {
        State::Hash(digest::Context::new(algorithm(code)))
    }

    pub(super) fn new_hmac(code: i64, key: &[u8]) -> State {
        let key = hmac::Key::new(hmac_algorithm(code), key);
        State::Hmac(hmac::Context::with_key(&key))
    }

    impl State {
        pub(super) fn update(&mut self, data: &[u8]) {
            match self {
                Self::Hash(context) => context.update(data),
                Self::Hmac(context) => context.update(data),
            }
        }

        pub(super) fn finish(self) -> Vec<u8> {
            match self {
                Self::Hash(context) => context.finish().as_ref().to_vec(),
                Self::Hmac(context) => context.sign().as_ref().to_vec(),
            }
        }
    }
}

/// Windows until M6: `ring` is not linked, so hashing is fatal (D-2130).
#[cfg(windows)]
mod engine {
    use crate::panic::fatal;

    /// No state: no hasher is ever made.
    #[derive(Clone)]
    pub(super) struct State;

    fn unsupported() -> ! {
        fatal(format_args!(
            "std::digest is not supported on Windows until M6 (D-2130)"
        ))
    }

    pub(super) fn hash(_: i64, _: &[u8]) -> Vec<u8> {
        unsupported()
    }

    pub(super) fn hmac(_: i64, _: &[u8], _: &[u8]) -> Vec<u8> {
        unsupported()
    }

    pub(super) fn new(_: i64) -> State {
        unsupported()
    }

    pub(super) fn new_hmac(_: i64, _: &[u8]) -> State {
        unsupported()
    }

    impl State {
        #[expect(
            clippy::unused_self,
            reason = "the same method as `ring`'s state, which Windows lacks until M6"
        )]
        pub(super) fn update(&mut self, _: &[u8]) {
            unsupported()
        }

        #[expect(
            clippy::unused_self,
            reason = "the same method as `ring`'s state, which Windows lacks until M6"
        )]
        pub(super) fn finish(self) -> Vec<u8> {
            unsupported()
        }
    }
}

/// The payload of a `Hasher` handle: the state, behind a lock because a
/// handle's payload is shared (`HandlePayload` is `Sync`), and changed
/// only while the handle's count is one.
struct Hasher {
    state: Mutex<engine::State>,
}

impl HandlePayload for Hasher {
    fn finalize(self, _: &mut dyn FnMut(Word)) {}
}

/// A new `Hasher` handle with count one that owns `state`.
fn new_hasher(state: engine::State) -> Word {
    let payload = Hasher {
        state: Mutex::new(state),
    };
    // SAFETY: a null context charges the current fiber's or the host's
    // domain.
    unsafe { handles::new_handle(ptr::null_mut(), HandleKind::Hasher, payload) }
}

/// The payload of a borrowed `Hasher` handle, checked inside a case
/// (D-1840, D-2055, D-2194): a `Hasher` from outside the case raises the
/// handle panic before anything else the kernel does. Unchecked for a null
/// `ctx`, a Rust caller with no fiber.
///
/// # Safety
///
/// `word` is a live `Hasher` handle, borrowed for as long as the result is
/// used; `ctx` is null or the running fiber, reached through an
/// `@std_context` wrapper, inside the kernel's guard.
unsafe fn hasher<'a>(ctx: *mut ExecCtx, word: Word) -> &'a Hasher {
    // SAFETY: forwarded from the caller.
    match unsafe { ctx.as_ref() } {
        // SAFETY: forwarded from the caller.
        Some(me) => unsafe { handles::payload_in::<Hasher>(me, word, HandleKind::Hasher) },
        // SAFETY: forwarded from the caller.
        None => unsafe { handles::payload::<Hasher>(word, HandleKind::Hasher) },
    }
}

/// The context a guard gets: `None` for a null `ctx`, when the current
/// fiber is used.
fn guard_ctx(ctx: *mut ExecCtx) -> Option<*mut ExecCtx> {
    (!ctx.is_null()).then_some(ctx)
}

/// `digest::sys_hash`, private: the hash of `data` with the algorithm of
/// `code` (D-2132).
///
/// # Safety
///
/// `data` is a live `Bytes`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_hash(code: i64, data: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let data = unsafe { values::bytes_of(data) };
        values::bytes(&engine::hash(code, data))
    })
}

/// `digest::sys_hmac`, private: the HMAC of `data` under `key` (D-2132).
///
/// # Safety
///
/// `key` and `data` are live `Bytes`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_hmac(code: i64, key: Word, data: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (key, data) = unsafe { (values::bytes_of(key), values::bytes_of(data)) };
        values::bytes(&engine::hmac(code, key, data))
    })
}

/// `digest::sys_new`, private: a hasher that has read nothing (D-2133).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn cheby_digest_sys_new(code: i64) -> Word {
    guarded(None, || new_hasher(engine::new(code)))
}

/// `digest::sys_new_hmac`, private: an HMAC hasher under `key` that has
/// read nothing (D-2133).
///
/// # Safety
///
/// `key` is a live `Bytes`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_new_hmac(code: i64, key: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let key = unsafe { values::bytes_of(key) };
        new_hasher(engine::new_hmac(code, key))
    })
}

/// `digest::sys_update`, private: `hasher` after reading `data` (D-2133).
/// At count one it is `hasher` itself, updated in place, with one more
/// reference for the caller (D-525); otherwise a new handle with a copy of
/// the state, and `hasher` is unchanged.
///
/// # Safety
///
/// `hasher` is a live `Hasher` handle and `data` a live `Bytes`, both
/// given for the call by the wrapper, which drops them afterwards; `ctx` is
/// null or the running fiber, given by the `@std_context` wrapper.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_update(
    ctx: *mut ExecCtx,
    hasher_word: Word,
    data: Word,
) -> Word {
    guarded(guard_ctx(ctx), || {
        // SAFETY: forwarded from the caller.
        let (payload, data) = unsafe { (hasher(ctx, hasher_word), values::bytes_of(data)) };
        // SAFETY: a live object.
        if unsafe { rc::is_unique(hasher_word) } {
            payload.state.lock().update(data);
            // SAFETY: the live argument, changed in place; the caller gets
            // a reference of its own (D-525).
            unsafe { rc::dup(hasher_word) };
            hasher_word
        } else {
            let mut state = payload.state.lock().clone();
            state.update(data);
            new_hasher(state)
        }
    })
}

/// `digest::sys_finish`, private: the hash or HMAC of what `hasher` has
/// read, from a copy of its state, so `hasher` is unchanged (D-2133).
///
/// # Safety
///
/// `hasher` is a live `Hasher` handle, borrowed for the call; `ctx` is
/// null or the running fiber, given by the `@std_context` wrapper.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_finish(
    ctx: *mut ExecCtx,
    hasher_word: Word,
) -> Word {
    guarded(guard_ctx(ctx), || {
        // SAFETY: forwarded from the caller.
        let state = unsafe { hasher(ctx, hasher_word) }.state.lock().clone();
        values::bytes(&state.finish())
    })
}

/// Whether `a` and `b` hold the same bytes, in a time that depends only on
/// their length when it is the same (D-2134).
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let difference = a
        .iter()
        .zip(b)
        .fold(0_u8, |acc, (x, y)| std::hint::black_box(acc | (x ^ y)));
    difference == 0
}

/// `digest::sys_equal`, private (D-2134).
///
/// # Safety
///
/// `a` and `b` are live `Bytes`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_equal(a: Word, b: Word) -> bool {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (values::bytes_of(a), values::bytes_of(b)) };
        same_bytes(a, b)
    })
}

/// The table of the reflected IEEE CRC32, one entry per byte value.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    reason = "a const loop: the index stays below 256, which fits u32 and the table"
)]
const CRC_TABLE: [u32; 256] = {
    let mut table = [0_u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

/// The CRC32 of the bytes that gave `crc` followed by `data` (D-2135).
#[expect(
    clippy::indexing_slicing,
    reason = "a u8 index into the 256 entries of the table"
)]
pub(crate) fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &byte in data {
        let index = usize::from((c.to_le_bytes()[0]) ^ byte);
        c = CRC_TABLE[index] ^ (c >> 8);
    }
    !c
}

/// `digest::sys_crc32_update`, private (D-2135).
///
/// # Safety
///
/// `data` is a live `Bytes`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_digest_sys_crc32_update(crc: u32, data: Word) -> u32 {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        crc32_update(crc, unsafe { values::bytes_of(data) })
    })
}

/// One kernel: symbol, address, C parameter types and C result type.
type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// Every `std::digest` kernel.
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
fn all() -> [Entry; 8] {
    [
        (
            "cheby_digest_sys_hash",
            cheby_digest_sys_hash as *const u8,
            &["i64", "Word"],
            "Word",
        ),
        (
            "cheby_digest_sys_hmac",
            cheby_digest_sys_hmac as *const u8,
            &["i64", "Word", "Word"],
            "Word",
        ),
        (
            "cheby_digest_sys_new",
            cheby_digest_sys_new as *const u8,
            &["i64"],
            "Word",
        ),
        (
            "cheby_digest_sys_new_hmac",
            cheby_digest_sys_new_hmac as *const u8,
            &["i64", "Word"],
            "Word",
        ),
        (
            "cheby_digest_sys_update",
            cheby_digest_sys_update as *const u8,
            &["Word", "Word"],
            "Word",
        ),
        (
            "cheby_digest_sys_finish",
            cheby_digest_sys_finish as *const u8,
            &["Word"],
            "Word",
        ),
        (
            "cheby_digest_sys_equal",
            cheby_digest_sys_equal as *const u8,
            &["Word", "Word"],
            "bool",
        ),
        (
            "cheby_digest_sys_crc32_update",
            cheby_digest_sys_crc32_update as *const u8,
            &["u32", "Word"],
            "u32",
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
#[path = "digest_tests.rs"]
mod tests;
