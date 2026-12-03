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
//! cache. Nothing is added to the allocation or free paths: the hook is
//! read only by a trim.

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
