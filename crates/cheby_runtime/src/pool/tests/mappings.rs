//! A pool in a process that has used up its mappings (D-3251). Only Linux
//! bounds their number, with `vm.max_map_count`, and a sanitizer maps memory of
//! its own when a thread starts.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Gate, child_with, wait_until};
use crate::pool::{Pool, Submitted};
use crate::sched::testing;
use crate::tls::on_pool_thread;

/// Every mapping that the system lets this process have but a few, which
/// [`Mappings::free`] gives back two at a time.
struct Mappings {
    /// A region whose every second page may be read, so that each page is a
    /// mapping of its own.
    region: *mut u8,
    /// The pages that may be read.
    split: usize,
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "a test helper: the counts are far below the width of a word"
)]
impl Mappings {
    const PAGE: usize = 65_536;

    /// Takes mappings until the system refuses one; `limit` is
    /// `vm.max_map_count`.
    fn exhaust(limit: usize) -> Self {
        // SAFETY: a new region at a place the system picks.
        let region = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                (limit + 2) * Self::PAGE,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        assert_ne!(region, libc::MAP_FAILED);
        let mut all = Self {
            region: region.cast(),
            split: 0,
        };
        while all.protect(all.split, libc::PROT_READ) {
            all.split += 1;
            assert!(all.split <= limit / 2, "the system has no limit");
        }
        all
    }

    /// Gives two mappings back.
    fn free(&mut self) {
        self.split -= 1;
        assert!(self.protect(self.split, libc::PROT_NONE));
    }

    /// Sets the protection of the `index`th page of those that
    /// [`Mappings::exhaust`] splits off; false when the system refuses.
    fn protect(&self, index: usize, protection: libc::c_int) -> bool {
        // SAFETY: a page of the region, which holds nothing.
        unsafe {
            let page = self.region.add((2 * index + 1) * Self::PAGE);
            libc::mprotect(page.cast(), Self::PAGE, protection) == 0
        }
    }
}

/// Leaves memory in glibc's one arena, which `MALLOC_ARENA_MAX` makes all
/// threads share. An allocation that needs a mapping fails without one, as
/// it does in any process, and this test is about the threads' own.
fn hold_memory() {
    let blocks: Vec<Box<[u8]>> = (0..64)
        .map(|_| vec![1; 64 * 1024].into_boxed_slice())
        .collect();
    // At the top of the arena, so that what is freed below stays in it.
    std::mem::forget(Box::new([1_u8; 1024]));
    drop(blocks);
}

/// D-3251, D-2655: a process that has no mapping left for the stack of a new
/// thread gets the job back, and one that has room for the stack alone gets
/// a thread. A thread of `std`, which maps a stack for signals too, ends the
/// process there.
// @decisions: D-3251, D-2655
#[test]
fn pool_without_a_mapping_left_a_job_comes_back() {
    const CHILD: &str = "CHEBY_RT_TEST_POOL_MAPPINGS";
    const NAME: &str = "pool::tests::mappings::pool_without_a_mapping_left_a_job_comes_back";
    let limit = std::fs::read_to_string("/proc/sys/vm/max_map_count").unwrap();
    let limit: usize = limit.trim().parse().unwrap();
    if limit > 1 << 21 {
        eprintln!("skipped: vm.max_map_count is {limit}, too many to use up");
        return;
    }
    if std::env::var_os(CHILD).is_none() {
        let (status, stderr) = child_with(NAME, &[(CHILD, "1"), ("MALLOC_ARENA_MAX", "1")]);
        assert!(status.success(), "{status}: {stderr}");
        assert!(stderr.contains("every job ran"), "{stderr}");
        return;
    }
    let pool = Pool::private(testing::hang());
    let gate = Gate::new();
    let ran = Arc::new(AtomicUsize::new(0));
    let (mut on_threads, mut refused) = (0, 0);
    hold_memory();
    let mut mappings = Mappings::exhaust(limit);
    for _ in 0..8 {
        for _ in 0..3 {
            let (gate, count) = (Arc::clone(&gate), Arc::clone(&ran));
            let submitted = pool.submit(Box::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
                assert!(!on_pool_thread() || gate.wait());
            }));
            let was_refused = match submitted {
                Submitted::Taken => {
                    on_threads += 1;
                    false
                }
                Submitted::Refused(job) => {
                    job();
                    refused += 1;
                    true
                }
            };
            wait_until(|| ran.load(Ordering::SeqCst) == on_threads + refused);
            if was_refused {
                break;
            }
        }
        mappings.free();
    }
    // A stack is one mapping or two, or none where glibc makes its guard
    // without one, so how many were refused depends on the system.
    assert!(on_threads >= 3, "{on_threads} threads for 14 mappings");
    gate.open();
    wait_until(|| pool.idle() == on_threads);
    eprintln!("every job ran, {on_threads} on threads and {refused} on this one");
}
