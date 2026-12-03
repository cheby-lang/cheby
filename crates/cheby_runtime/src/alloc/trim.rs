//! What an idle worker gives back (D-2141): a worker the monitor asks to
//! trim itself, one that has not been busy for a second, empties its block
//! cache and asks the global allocator to collect the thread's heap and
//! purge what is free.
//!
//! The runtime does not know the global allocator. The binary that sets
//! one with a collect registers it here: `cheby` and the runtime archive
//! of executables register mimalloc's (D-890), the archive in its entry
//! symbol (D-2142). Every other binary that
//! links the runtime, such as the tests, the sanitizer builds, Miri and the
//! fuzz targets, registers nothing, and a trim then only empties the block
//! cache.
//!
//! A free that releases at least [`LARGE_FREE_BYTES`] calls the same
//! collect at once, on the thread that freed (D-2145): mimalloc puts the
//! pages of later allocations in fresh memory rather than in the pages
//! that free emptied, which stay resident until its purge delay passes.
//! The free path pays one comparison for it.

use std::sync::OnceLock;

use super::BlockCache;
use crate::tls;

/// The global allocator's collect, once registered.
static COLLECT: OnceLock<fn()> = OnceLock::new();

/// Registers `collect`, which collects the calling thread's heap of the
/// global allocator and gives free memory back to the system, for idle
/// workers to call (D-2141). The first registration stays: a later one is
/// ignored, since a process has one global allocator.
pub fn set_idle_collect(collect: fn()) {
    let _ = COLLECT.set(collect);
}

/// How many bytes one free must release for the runtime to call the
/// registered collect right after it (D-2145).
pub(crate) const LARGE_FREE_BYTES: u64 = 4 << 20;

/// Calls the registered collect, if any, when one free released `bytes`,
/// at least [`LARGE_FREE_BYTES`] (D-2145). The calling thread holds no
/// borrow of its block cache.
#[inline]
pub(crate) fn after_free(bytes: u64) {
    if bytes >= LARGE_FREE_BYTES {
        collect_now();
    }
}

/// Empties the calling thread's block cache and calls the registered
/// collect, as a trim does, when a collect is registered: the blocks the
/// cache keeps would hold their pages live, and a page that stays live
/// keeps mimalloc placing new pages next to it.
#[cold]
#[inline(never)]
fn collect_now() {
    if let Some(collect) = COLLECT.get() {
        tls::with_cache(BlockCache::release);
        collect();
    }
}

/// Trims the calling thread, a worker parked with no fiber current: gives
/// every block of its block cache back to the global allocator, then calls
/// the registered collect, if any. In poisoning mode, under the address
/// sanitizer and while a test keeps freed blocks out of it, the cache is
/// empty already.
pub(crate) fn trim_thread() {
    tls::with_cache(BlockCache::release);
    if let Some(collect) = COLLECT.get() {
        collect();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{LARGE_FREE_BYTES, set_idle_collect};
    use crate::abi::Word;
    use crate::alloc::tests::tuple;
    use crate::{object, rc};

    /// The collects asked for in this process: each test runs in its own
    /// process under nextest, so the registration below is the first.
    static COLLECTS: AtomicUsize = AtomicUsize::new(0);

    fn count_collect() {
        COLLECTS.fetch_add(1, Ordering::SeqCst);
    }

    /// A chain of `count` one-field tuples, 16 bytes each, which one drop
    /// frees in one free.
    fn chain(count: u64) -> Word {
        let mut word = object::nil();
        for _ in 0..count {
            word = tuple(&[word]);
        }
        word
    }

    /// D-2145: a free that releases `LARGE_FREE_BYTES` calls the
    /// registered collect once, and a smaller one does not.
    #[test]
    fn only_a_large_free_calls_the_collect() {
        set_idle_collect(count_collect);
        let small = chain(LARGE_FREE_BYTES / 16 - 1);
        // SAFETY: the only reference.
        unsafe { rc::drop(small) };
        assert_eq!(COLLECTS.load(Ordering::SeqCst), 0);
        let large = chain(LARGE_FREE_BYTES / 16);
        // SAFETY: the only reference.
        unsafe { rc::drop(large) };
        assert_eq!(COLLECTS.load(Ordering::SeqCst), 1);
    }
}
