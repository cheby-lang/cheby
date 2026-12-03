//! The two changes the workspace's copy of `libmimalloc-sys` makes to
//! mimalloc (D-2143, D-2144, `vendor/libmimalloc-sys/CHEBY.md`): a 24-byte request
//! takes a 24-byte block, and the pages a large free empties in the
//! arena's first chunk are reused before fresh memory in the next chunk.
//! An upgrade that loses either fails here. The test binary keeps Rust's
//! system allocator, so only these tests reach mimalloc, and each test runs
//! in a process of its own under nextest.

use std::ffi::c_void;

use libmimalloc_sys::{mi_free, mi_malloc};

unsafe extern "C" {
    /// mimalloc's `mi_usable_size`, which `libmimalloc-sys` declares only
    /// behind its `extended` feature.
    fn mi_usable_size(p: *const c_void) -> usize;
}

/// Allocates `count` blocks of `size` bytes.
fn blocks(count: usize, size: usize) -> Vec<*mut c_void> {
    (0..count)
        .map(|_| {
            // SAFETY: any size.
            let block = unsafe { mi_malloc(size) };
            assert!(!block.is_null(), "mimalloc refused {size} bytes");
            block
        })
        .collect()
}

/// Frees blocks that `blocks` allocated.
fn free(blocks: Vec<*mut c_void>) {
    for block in blocks {
        // SAFETY: a live block from `mi_malloc`.
        unsafe { mi_free(block) };
    }
}

#[test]
fn a_24_byte_request_takes_a_24_byte_block() {
    let block = blocks(1, 24);
    for &one in &block {
        // SAFETY: a live block from `mi_malloc`.
        assert_eq!(unsafe { mi_usable_size(one) }, 24);
    }
    free(block);
}

/// The shape of `binary_trees` in the comparison: 10 MiB stays live, then
/// 24 MiB of nodes are freed, which ends past the arena's first 32 MiB
/// chunk, and 12 MiB are allocated again. Unpatched, mimalloc puts the new
/// pages in fresh memory of the second chunk and reuses about a third of
/// the freed range.
#[test]
fn freed_pages_of_the_first_chunk_are_reused() {
    const MIB: usize = 1 << 20;
    let floor = blocks(10 * MIB / 64, 64);
    let freed = blocks(24 * MIB / 24, 24);
    let low = freed.iter().map(|block| block.addr()).min().unwrap_or(0);
    let high = freed.iter().map(|block| block.addr()).max().unwrap_or(0);
    free(freed);
    let again = blocks(12 * MIB / 24, 24);
    let inside = again
        .iter()
        .filter(|block| (low..=high).contains(&block.addr()))
        .count();
    assert!(
        inside >= again.len() / 10 * 9,
        "{inside} of {} new blocks reuse the freed range",
        again.len()
    );
    free(again);
    free(floor);
}
