//! Stack slots and the regions they are carved from (D-677, D-678).
//!
//! Stacks come in power-of-two classes from 512 KiB to 16 GiB. A class
//! carves its slots from regions of `max(1 GiB, 8 slots)`, each one
//! `mmap(PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_NORESERVE)`
//! with one more page below the slots, which is `PROT_NONE`. Regions are
//! never unmapped while the process runs, so a stale pointer into a slot,
//! such as the monitor's pointer to a finished fiber's control block,
//! always points to mapped memory (I-8). Only pages are released.
//!
//! - **Reuse.** Free slots are kept per class and reused LIFO, so the
//!   warm pages of a recently used slot are reused first. A class keeps
//!   at most [`FREE_KEEP`] free slots warm; beyond that, a slot given back
//!   is released whole and kept apart, and is handed out only when no
//!   warm slot is free.
//! - **Release.** A fiber writes down to [`STACK_HEADROOM`] below its
//!   lowest soft limit, the watermark, without lowering it. A slot whose
//!   watermark minus that headroom is below its warm top ([`WARM_KEEP`]
//!   below the top) has every page below the warm top released, with
//!   `madvise(MADV_DONTNEED)` on Linux and a `MAP_FIXED` remap elsewhere
//!   (macOS's `MADV_FREE` is lazy and would make memory tests flaky). So
//!   a free slot never holds a written page below its warm top.
//! - **Debug guard pages** (D-678). In builds with debug assertions the
//!   lowest page of every slot is `PROT_NONE`, unless
//!   `CHEBY_RT_STACK_GUARD=0`. Release builds keep D-124's rule of no
//!   guard page per slot.
//! - **Windows** (D-3146) reserves a region without committing it, since
//!   it charges committed memory against its limit whether it is written or
//!   not. A fresh slot has its top `INITIAL_COMMIT` bytes committed with a guard
//!   page below, and Windows itself commits the next page each time the
//!   running fiber touches the guard, as it does for a thread's stack: the
//!   switch gives the thread block the slot's bounds. A slot remembers how
//!   low that went ([`StackSlot::committed_bottom`]). A release decommits
//!   the pages. A slot released whole keeps those of its control block
//!   committed, without their memory, so that I-8 holds, and gets the rest
//!   back when it is handed out again.
//! - **The fiber control block** lives at the top of its slot, placed
//!   with [`StackSlot::reserve_top`]; the stack grows down from below it.
//! - **No transparent huge pages** (D-761). On Linux every region is
//!   `madvise(MADV_NOHUGEPAGE)`, so a warm free slot keeps its few written
//!   pages, not a whole 2 MiB range.
//! - **Counters** ([`SlotCounts`], D-824): slots taken
//!   warm, taken cold or carved, and released whole or deep, counted only
//!   on demand (D-768) and printed by `CHEBY_RT_STATS=1`.
//!
//! Strict overcommit (`vm.overcommit_memory=2`) is not supported: a
//! region that cannot be mapped makes [`StackPool::take`] fail with
//! [`StackError::OutOfMemory`], which `spawn` reports as D-642's
//! `out of memory` panic (D-677).

use std::fmt;
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::entry::STACK_HEADROOM;
#[cfg(cheby_sanitize = "address")]
use crate::fiber::sanitizer;
use crate::panic::fatal;

/// The smallest class: 512 KiB, for the runtime's internal entries.
pub const MIN_STACK: usize = 512 << 10;

/// The largest class: 16 GiB (D-677).
pub const MAX_STACK: usize = 16 << 30;

/// The smallest stack a user may request (D-660, D-677).
pub const MIN_USER_STACK: usize = 1 << 20;

/// The number of classes, 512 KiB to 16 GiB.
const CLASSES: usize = 16;

/// The `log2` of [`MIN_STACK`].
const MIN_SHIFT: u32 = MIN_STACK.trailing_zeros();

/// The least size of a region's slots.
const REGION_BYTES: usize = 1 << 30;

/// The least number of slots in a region.
const REGION_SLOTS: usize = 8;

/// How far below the top of its slot a fiber's first soft limit lies
/// (architecture §1.2). A fiber whose watermark stayed at it never went
/// deep.
pub const WARM_BYTES: usize = 128 << 10;

/// The part of a slot below its top that a watermark release keeps: the
/// first soft limit's [`WARM_BYTES`] plus D-457's [`STACK_HEADROOM`],
/// which a fiber may write below its soft limit without lowering it (a
/// checked frame of up to 64 KiB, D-679, and the runtime and foreign
/// calls made from it). A fiber that never lowered its first soft limit
/// wrote only here, so giving its slot back costs no system call.
pub const WARM_KEEP: usize = WARM_BYTES + STACK_HEADROOM;

/// The free slots a class keeps warm. A slot given back beyond them has
/// all its pages released.
///
/// D-749's 64 is kept, with the numbers. A warm
/// free slot holds the pages its fiber wrote above its warm top, up to
/// [`WARM_KEEP`] (384 KiB), so a class keeps at most 64 x 384 KiB =
/// 24 MiB resident in free slots, the budget D-761 counts. The limit
/// costs spawn-heavy programs at one thread: MA's sweep on `spawn_join`
/// (scopes of 1000 fibers that write almost no stack) took 0.63 s at 64
/// (0.48 s of system time releasing slots whole, 95040 page reclaims),
/// 0.52 s at 256 and 0.11 s at 1024, at the same peak RSS; at 2 and 4
/// threads the three are equal. A higher limit raises that bound for
/// fibers that do write their warm part: a burst of 1000 fibers each about
/// 46 KiB deep peaked at 104 MiB with 1024 against 60 MiB with 64 at one
/// thread, and after a burst of 1100 fibers that went deep, 1024 kept
/// 338 MiB resident against 37 MiB for 64 (gate 3's review, MEM-W3-1 and
/// ROB-W3-2). Checkpoint 4a kept 64 on these numbers, with no new entry.
pub const FREE_KEEP: usize = 64;

/// What a fresh slot has committed below its top on Windows (D-3146): a
/// fiber's control block and the frames of a small body.
#[cfg(windows)]
pub(crate) const INITIAL_COMMIT: usize = 16 << 10;

/// The most a slot reserves at its top with [`StackSlot::reserve_top`].
pub const MAX_RESERVE: usize = 64 << 10;

/// The alignment of a stack pointer on every supported platform.
const STACK_ALIGN: usize = 16;

/// Why a stack slot could not be handed out or reserved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackError {
    /// The request is larger than the largest class, 16 GiB.
    TooLarge {
        /// The requested size in bytes.
        requested: usize,
    },
    /// A region could not be mapped, or a slot's guard page could not be
    /// set: the address space or the kernel's mapping table is exhausted.
    OutOfMemory {
        /// The size of the mapping that failed.
        bytes: usize,
    },
    /// [`StackSlot::reserve_top`] was asked for more than [`MAX_RESERVE`]
    /// in all, or with an alignment that is not a power of two.
    BadReserve {
        /// The requested size in bytes.
        bytes: usize,
        /// The requested alignment.
        align: usize,
    },
    /// This platform has no stack regions (the browser).
    Unsupported,
}

impl fmt::Display for StackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { requested } => {
                write!(f, "a stack of {requested} bytes exceeds the largest class")
            }
            Self::OutOfMemory { bytes } => {
                write!(f, "a stack region of {bytes} bytes could not be mapped")
            }
            Self::BadReserve { bytes, align } => write!(
                f,
                "cannot reserve {bytes} bytes aligned to {align} at the top of a stack slot"
            ),
            Self::Unsupported => f.write_str("fiber stacks are not supported on this platform"),
        }
    }
}

impl std::error::Error for StackError {}

/// The class a request of `bytes` falls into: `bytes` rounded up to a
/// power of two, at least [`MIN_STACK`], or `None` above [`MAX_STACK`].
#[must_use]
pub fn class_size(bytes: usize) -> Option<usize> {
    if bytes > MAX_STACK {
        return None;
    }
    bytes.max(MIN_STACK).checked_next_power_of_two()
}

/// A user-requested stack size clamped to D-660's range, 1 MiB to 16 GiB
/// (D-659, D-677). The pool then rounds it up to its class.
#[must_use]
pub fn clamp_user_size(bytes: u64) -> usize {
    usize::try_from(bytes).map_or(MAX_STACK, |bytes| bytes.clamp(MIN_USER_STACK, MAX_STACK))
}

/// The index of a class size in the pool's table.
fn class_index(size: usize) -> Option<usize> {
    if !size.is_power_of_two() || !(MIN_STACK..=MAX_STACK).contains(&size) {
        return None;
    }
    usize::try_from(size.trailing_zeros().checked_sub(MIN_SHIFT)?).ok()
}

/// A stack slot handed out by a [`StackPool`]: `size` bytes from
/// `bottom` up, owned by whoever holds this value until it goes back
/// with [`StackPool::give_back`] or [`StackPool::quarantine`]. Dropping
/// it instead keeps the slot out of use for the rest of the process, like
/// a quarantine.
#[derive(Debug)]
pub struct StackSlot {
    /// The lowest address of the slot, including its guard page.
    bottom: usize,
    /// The class size.
    size: usize,
    /// The bytes protected at the bottom: one page or none.
    guard: usize,
    /// The bytes reserved at the top with [`StackSlot::reserve_top`].
    reserved: usize,
    /// See [`StackSlot::committed_bottom`].
    committed: usize,
    /// Whether the leak sanitizer scans the slot now
    /// ([`sanitizer::scan_as_root`]); address sanitizer builds only.
    #[cfg(cheby_sanitize = "address")]
    scanned: std::sync::atomic::AtomicBool,
}

impl StackSlot {
    /// The lowest address of the slot. With a debug guard page, the page
    /// at this address is `PROT_NONE`.
    #[must_use]
    pub fn bottom(&self) -> usize {
        self.bottom
    }

    /// The address one past the highest byte of the slot.
    #[must_use]
    pub fn top(&self) -> usize {
        // The slot lies inside a mapping, so its end does not overflow.
        self.bottom.wrapping_add(self.size)
    }

    /// The size of the slot, its class.
    #[must_use]
    pub fn size(&self) -> usize {
        self.size
    }

    /// The lowest address the stack may use: above the guard page, if any.
    #[must_use]
    pub fn usable_bottom(&self) -> usize {
        self.bottom.wrapping_add(self.guard)
    }

    /// The lowest address with memory behind it: on Windows the end of the
    /// guard page, where the last fiber on the slot left it (D-3146), and
    /// [`usable_bottom`](Self::usable_bottom) elsewhere.
    #[must_use]
    pub fn committed_bottom(&self) -> usize {
        self.committed
    }

    /// Records how low the stack of the fiber that ran on the slot is
    /// committed: the `StackLimit` its last switch saved (D-3146).
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn set_committed(&mut self, limit: usize) {
        if !(self.usable_bottom()..=self.committed).contains(&limit) {
            fatal(format_args!(
                "a fiber's stack limit {limit:#x} is outside its slot"
            ));
        }
        self.committed = limit;
    }

    /// Commits the slot down to `low`, for a write that no fiber running on
    /// the slot makes. Nothing to do where whole regions are writable.
    fn commit(&mut self, low: usize) -> Result<(), StackError> {
        let low = page_floor(low, os::page_size()).max(self.usable_bottom());
        if low < self.committed {
            os::commit(self.usable_bottom(), low, self.committed)?;
            self.committed = low;
        }
        Ok(())
    }

    /// Releases every page below the warm top.
    fn release_deep(&mut self, warm_top: usize) {
        self.committed = os::release_deep(self.usable_bottom(), self.committed, warm_top);
    }

    /// Releases the whole slot. Its control block stays readable (I-8).
    fn release_whole(&mut self) {
        let block = page_floor(
            self.top().wrapping_sub(self.reserved.max(1)),
            os::page_size(),
        );
        self.committed = os::release_whole(self.usable_bottom(), self.committed, block, self.top());
    }

    /// Whether a fiber whose lowest soft limit was `watermark` may have left
    /// a written page below the warm top.
    fn went_deep(&self, watermark: usize, warm_top: usize) -> bool {
        watermark.saturating_sub(STACK_HEADROOM) < warm_top
            || (cfg!(windows) && self.committed < warm_top)
    }

    /// Whether the lowest page of the slot is a debug guard page (D-678).
    #[must_use]
    pub fn guarded(&self) -> bool {
        self.guard != 0
    }

    /// The lowest stack limit a fiber on this slot may have: the bottom
    /// plus D-457's headroom of 256 KiB, which leaves room below the last
    /// entry check for the slow path and runtime calls (D-677).
    #[must_use]
    pub fn hard_limit(&self) -> usize {
        self.bottom.wrapping_add(STACK_HEADROOM)
    }

    /// The highest stack pointer a fresh frame may start from: the top
    /// below everything reserved, aligned down to 16 bytes.
    #[must_use]
    pub fn stack_top(&self) -> usize {
        self.top().wrapping_sub(self.reserved) & !(STACK_ALIGN - 1)
    }

    /// Whether `address` lies inside the slot.
    #[must_use]
    pub fn contains(&self, address: usize) -> bool {
        (self.bottom..self.top()).contains(&address)
    }

    /// The lowest address of the part a watermark release keeps:
    /// [`WARM_KEEP`] below the top, rounded down to a page.
    fn warm_top(&self, page: usize) -> usize {
        page_floor(self.top().saturating_sub(WARM_KEEP), page)
    }

    /// Reserves `bytes` aligned to `align` at the top of the slot, below
    /// what is already reserved, and returns their start. The fiber
    /// control block lives there (D-677); the stack starts below it, at
    /// [`stack_top`](Self::stack_top). The memory is zeroed in a fresh
    /// slot and holds old data in a reused one. A reservation lasts until
    /// the slot goes back to its pool.
    ///
    /// # Errors
    ///
    /// [`StackError::BadReserve`] if `align` is not a power of two or the
    /// reservations would exceed [`MAX_RESERVE`] in all;
    /// [`StackError::OutOfMemory`] if they reach below the committed part
    /// (Windows) and it cannot grow.
    pub fn reserve_top(&mut self, bytes: usize, align: usize) -> Result<NonNull<u8>, StackError> {
        let bad = StackError::BadReserve { bytes, align };
        if !align.is_power_of_two() {
            return Err(bad);
        }
        let start = self
            .top()
            .wrapping_sub(self.reserved)
            .checked_sub(bytes)
            .ok_or(bad)?
            & !(align.wrapping_sub(1));
        let reserved = self.top().wrapping_sub(start);
        if reserved > MAX_RESERVE {
            return Err(bad);
        }
        // One page more, for the first frame.
        self.commit(start.saturating_sub(os::page_size()))?;
        self.reserved = reserved;
        NonNull::new(std::ptr::with_exposed_provenance_mut(start)).ok_or(bad)
    }

    /// D-881: has the leak sanitizer scan the slot's usable
    /// part while it is handed out; a no-op without the address cfg.
    fn scan_as_root(&self) {
        #[cfg(cheby_sanitize = "address")]
        if !self.scanned.swap(true, Ordering::Relaxed) {
            sanitizer::scan_as_root(
                self.usable_bottom(),
                self.top().wrapping_sub(self.usable_bottom()),
            );
        }
        #[cfg(not(cheby_sanitize = "address"))]
        let _ = self;
    }

    /// Undoes [`scan_as_root`](Self::scan_as_root) when the slot is given
    /// back, once.
    fn stop_scanning(&self) {
        #[cfg(cheby_sanitize = "address")]
        if self.scanned.swap(false, Ordering::Relaxed) {
            sanitizer::stop_scanning(
                self.usable_bottom(),
                self.top().wrapping_sub(self.usable_bottom()),
            );
        }
        #[cfg(not(cheby_sanitize = "address"))]
        let _ = self;
    }

    /// The slot as a free list keeps it.
    fn free(&self) -> Free {
        Free {
            bottom: self.bottom,
            committed: self.committed,
        }
    }

    /// Releases the whole pages of `[low, high)` that lie inside the
    /// usable part of the slot: they read as zero afterwards and use no
    /// memory until touched again. For a quarantined slot, whose dead
    /// frames lie between a parked context and the top.
    ///
    /// # Safety
    ///
    /// Nothing live is stored in `[low, high)`: no frame that will be
    /// resumed or read, and no part of the fiber control block that will be
    /// read.
    pub unsafe fn release(&self, low: usize, high: usize) {
        let page = os::page_size();
        // Below the committed part nothing was written.
        let Some(low) = low.max(self.committed).checked_next_multiple_of(page) else {
            return;
        };
        let high = page_floor(high.min(self.top()), page);
        if high > low {
            os::release(low, high.wrapping_sub(low));
        }
    }
}

/// `address` rounded down to a multiple of `page`, a power of two.
fn page_floor(address: usize, page: usize) -> usize {
    address & !(page.wrapping_sub(1))
}

/// What one class of a pool has done, for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassCounts {
    /// Regions mapped for the class; they are never unmapped.
    pub regions: usize,
    /// Slots carved from the regions so far.
    pub carved: usize,
    /// Free slots, warm or released whole.
    pub free: usize,
    /// Slots quarantined: never handed out again.
    pub quarantined: usize,
}

/// What a pool's slots did, over every class, for `CHEBY_RT_STATS`
/// (D-824, extends D-635). Counted only on demand
/// (D-768): while [`crate::stats::counting`] is off, every field stays 0.
/// Every slot handed out is counted once, as taken warm, taken cold or
/// carved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlotCounts {
    /// Slots handed out from a warm free list (D-749).
    pub taken_warm: u64,
    /// Slots handed out from the list of slots released whole, because no
    /// warm slot was free.
    pub taken_cold: u64,
    /// Fresh slots carved from a region.
    pub carved: u64,
    /// Slots given back beyond the class's [`FREE_KEEP`] warm free slots,
    /// and so released whole (one system call each).
    pub released_whole: u64,
    /// Slots given back as warm whose pages below the warm top were
    /// released first, because the fiber went deep (one system call
    /// each).
    pub deep_released: u64,
}

/// The atomic counters behind [`SlotCounts`].
#[derive(Debug, Default)]
struct SlotCounters {
    /// See [`SlotCounts::taken_warm`].
    taken_warm: AtomicU64,
    /// See [`SlotCounts::taken_cold`].
    taken_cold: AtomicU64,
    /// See [`SlotCounts::carved`].
    carved: AtomicU64,
    /// See [`SlotCounts::released_whole`].
    released_whole: AtomicU64,
    /// See [`SlotCounts::deep_released`].
    deep_released: AtomicU64,
}

/// Adds one to `counter` when the runtime counts (D-768); otherwise costs
/// one relaxed load of the process-wide flag.
fn count(counter: &AtomicU64) {
    if crate::stats::counting() {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// The free slots a [`SlotCache`] holds at most.
const CACHE_SLOTS: usize = 4;

/// Up to four free slots kept by one worker for its own spawns
/// (D-825, refines D-677 and D-749); touched only from
/// that worker's thread, never counted against D-749's limit, drained
/// when it ends.
///
/// A cached slot is warm: [`StackPool::give_back_cached`] releases its
/// pages below the warm top first, as [`StackPool::give_back`] does, so a
/// cached slot never holds a written page below its warm top. Only a slot
/// that may be reused enters a cache: never one that a teardown skipped
/// or a halt froze, whose control block a completion may still write
/// (MEM-W1-1).
#[derive(Debug, Default)]
pub(crate) struct SlotCache {
    /// The cached slots; the most recently cached of a class is taken
    /// first.
    slots: [Option<StackSlot>; CACHE_SLOTS],
}

impl SlotCache {
    /// An empty cache.
    pub(crate) const fn new() -> Self {
        SlotCache {
            slots: [const { None }; CACHE_SLOTS],
        }
    }

    /// The number of slots cached.
    pub(crate) fn len(&self) -> usize {
        self.slots.iter().filter(|entry| entry.is_some()).count()
    }
}

/// A free slot: what a [`StackSlot`] of its class is made from again.
#[derive(Debug, Clone, Copy)]
struct Free {
    /// See [`StackSlot::bottom`].
    bottom: usize,
    /// See [`StackSlot::committed_bottom`].
    committed: usize,
}

/// One class's free lists and the unused rest of its newest region.
#[derive(Debug, Default)]
struct ClassState {
    /// The free slots whose top pages are kept, at most [`FREE_KEEP`],
    /// reused last in, first out.
    warm: Vec<Free>,
    /// The free slots released whole, reused last in, first out once no
    /// warm slot is free.
    cold: Vec<Free>,
    /// Slots given back as warm whose deep pages are being released
    /// outside the lock; they count against [`FREE_KEEP`].
    releasing: usize,
    /// The next uncarved slot of the newest region.
    next: usize,
    /// The end of the newest region.
    end: usize,
    /// See [`ClassCounts`].
    regions: usize,
    /// See [`ClassCounts`].
    carved: usize,
    /// See [`ClassCounts`].
    quarantined: usize,
}

/// The process-wide pool of stack slots, shared by every runtime
/// (D-677). Each class has its own lock, held only for list operations
/// and the mapping of a new region, never across a switch (I-5).
#[derive(Debug)]
pub struct StackPool {
    /// Whether every slot gets a debug guard page (D-678).
    guard_pages: bool,
    /// The page size.
    page: usize,
    /// One entry per class, smallest first.
    classes: [Mutex<ClassState>; CLASSES],
    /// What the slots did, counted on demand (D-768).
    counters: SlotCounters,
}

impl StackPool {
    /// The process-global pool. Its guard pages follow D-678: on in builds
    /// with debug assertions unless `CHEBY_RT_STACK_GUARD=0`, read once.
    #[must_use]
    pub fn global() -> &'static StackPool {
        static POOL: OnceLock<StackPool> = OnceLock::new();
        POOL.get_or_init(Self::from_env)
    }

    /// A pool configured as [`global`](Self::global) is.
    pub(crate) fn from_env() -> StackPool {
        let enabled = cfg!(debug_assertions)
            && std::env::var_os("CHEBY_RT_STACK_GUARD").is_none_or(|value| value != "0");
        Self::new(enabled)
    }

    /// A separate pool, with or without guard pages. Its regions are never
    /// unmapped either, so only tests make more than the global one.
    pub(crate) fn new(guard_pages: bool) -> StackPool {
        StackPool {
            guard_pages,
            page: os::page_size(),
            classes: std::array::from_fn(|_| Mutex::new(ClassState::default())),
            counters: SlotCounters::default(),
        }
    }

    /// What this pool's slots did so far, over every class
    /// (D-824): all zero unless the runtime counts
    /// (D-768). `CHEBY_RT_STATS=1` prints the global pool's.
    #[must_use]
    pub fn slot_counts(&self) -> SlotCounts {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        SlotCounts {
            taken_warm: read(&self.counters.taken_warm),
            taken_cold: read(&self.counters.taken_cold),
            carved: read(&self.counters.carved),
            released_whole: read(&self.counters.released_whole),
            deep_released: read(&self.counters.deep_released),
        }
    }

    /// Whether the slots of this pool have debug guard pages.
    #[must_use]
    pub fn guard_pages(&self) -> bool {
        self.guard_pages
    }

    /// Hands out a slot of at least `bytes`, rounded up to its class: the
    /// most recently given back warm slot of the class, else the most
    /// recently given back one released whole, else a fresh one.
    ///
    /// # Errors
    ///
    /// [`StackError::TooLarge`] above 16 GiB, [`StackError::OutOfMemory`]
    /// if a new region or a guard page cannot be mapped, and
    /// [`StackError::Unsupported`] where there are no regions.
    pub fn take(&self, bytes: usize) -> Result<StackSlot, StackError> {
        let too_large = StackError::TooLarge { requested: bytes };
        let size = class_size(bytes).ok_or(too_large)?;
        let class = class_index(size)
            .and_then(|index| self.classes.get(index))
            .ok_or(too_large)?;
        let mut state = class.lock();
        let (free, counter) = if let Some(free) = state.warm.pop() {
            (free, &self.counters.taken_warm)
        } else if let Some(mut free) = state.cold.pop() {
            let usable = free.bottom.wrapping_add(self.guard());
            match os::open(usable, free.committed, free.bottom.wrapping_add(size)) {
                Ok(committed) => free.committed = committed,
                Err(error) => {
                    state.cold.push(free);
                    return Err(error);
                }
            }
            (free, &self.counters.taken_cold)
        } else {
            (self.carve(&mut state, size)?, &self.counters.carved)
        };
        drop(state);
        count(counter);
        let slot = StackSlot {
            bottom: free.bottom,
            size,
            guard: self.guard(),
            reserved: 0,
            committed: free.committed,
            #[cfg(cheby_sanitize = "address")]
            scanned: std::sync::atomic::AtomicBool::new(false),
        };
        slot.scan_as_root();
        Ok(slot)
    }

    /// The bytes protected at the bottom of every slot.
    fn guard(&self) -> usize {
        if self.guard_pages { self.page } else { 0 }
    }

    /// Carves a fresh slot of `size` from the class's newest region,
    /// mapping a new region first if it is full.
    fn carve(&self, state: &mut ClassState, size: usize) -> Result<Free, StackError> {
        if state.end.wrapping_sub(state.next) < size {
            let slots = size
                .checked_mul(REGION_SLOTS)
                .map(|bytes| bytes.max(REGION_BYTES));
            let Some(len) = slots.and_then(|bytes| bytes.checked_add(self.page)) else {
                return Err(StackError::OutOfMemory { bytes: usize::MAX });
            };
            let base = os::map(len)?;
            if !os::protect_none(base, self.page) {
                // SAFETY: the region was just mapped and no slot of it was
                // handed out, so nothing points into it.
                unsafe { os::unmap(base, len) };
                return Err(StackError::OutOfMemory { bytes: len });
            }
            state.next = base.wrapping_add(self.page);
            state.end = base.wrapping_add(len);
            state.regions = state.regions.saturating_add(1);
        }
        let bottom = state.next;
        if self.guard_pages && !os::protect_none(bottom, self.page) {
            return Err(StackError::OutOfMemory { bytes: self.page });
        }
        let top = bottom.wrapping_add(size);
        let committed = os::open(bottom.wrapping_add(self.guard()), top, top)?;
        state.next = top;
        state.carved = state.carved.saturating_add(1);
        Ok(Free { bottom, committed })
    }

    /// Takes a slot back for reuse. `watermark` is the fiber's lowest soft
    /// limit while the slot was out (the lowest stack limit its entry
    /// checks used), [`StackSlot::bottom`] when unknown, or `usize::MAX` for
    /// a slot no fiber ran on. The fiber may have written down to D-457's
    /// [`STACK_HEADROOM`] below it. If that is below the warm top
    /// ([`WARM_KEEP`] below the top), every page below the warm top is
    /// released first. If the class already keeps [`FREE_KEEP`] warm free
    /// slots, the whole slot is released, and it is handed out again only
    /// when no warm slot is free (D-677, ADR-0032).
    ///
    /// (D-749) D-677 says only that "pages below a depth
    /// watermark are released on reuse". The released range is everything
    /// from the usable bottom up to the warm top, not just the pages the
    /// fiber touched, and the release happens here, when the slot joins the
    /// free list, so that a free slot never holds a written page below its
    /// warm top. The warm top lies [`STACK_HEADROOM`] below the first soft
    /// limit, so a fiber that never lowered it costs no system call.
    ///
    /// Nothing stored in the slot may be used after this call. The slot
    /// must come from this pool; a size that is no class is a broken
    /// invariant and ends the process.
    pub fn give_back(&self, mut slot: StackSlot, watermark: usize) {
        slot.stop_scanning();
        let Some(class) = class_index(slot.size).and_then(|index| self.classes.get(index)) else {
            fatal(format_args!(
                "a stack slot of {} bytes is not a class",
                slot.size
            ));
        };
        let warm_top = slot.warm_top(self.page);
        let deep = slot.went_deep(watermark, warm_top);
        let mut state = class.lock();
        // Decided under the same lock as the push, counting the warm slots
        // still being released, so the class never keeps more than
        // `FREE_KEEP` warm.
        let keep_warm = state.warm.len().saturating_add(state.releasing) < FREE_KEEP;
        if keep_warm && !deep {
            state.warm.push(slot.free());
            return;
        }
        if keep_warm {
            state.releasing = state.releasing.saturating_add(1);
        }
        // The system call runs outside the lock.
        drop(state);
        count(if keep_warm {
            &self.counters.deep_released
        } else {
            &self.counters.released_whole
        });
        if keep_warm {
            slot.release_deep(warm_top);
        } else {
            slot.release_whole();
        }
        let mut state = class.lock();
        if keep_warm {
            state.releasing = state.releasing.saturating_sub(1);
            state.warm.push(slot.free());
        } else {
            state.cold.push(slot.free());
        }
    }

    /// `take`, served from `cache` first when it holds a slot of `bytes`'
    /// class (D-825). A slot from the cache counts as
    /// taken warm.
    ///
    /// # Errors
    ///
    /// As [`take`](Self::take).
    pub(crate) fn take_cached(
        &self,
        cache: &mut SlotCache,
        bytes: usize,
    ) -> Result<StackSlot, StackError> {
        let size = class_size(bytes).ok_or(StackError::TooLarge { requested: bytes })?;
        for entry in cache.slots.iter_mut().rev() {
            if entry.as_ref().is_some_and(|slot| slot.size == size)
                && let Some(mut slot) = entry.take()
            {
                // Its reservations ended when it was given back.
                slot.reserved = 0;
                count(&self.counters.taken_warm);
                slot.scan_as_root();
                return Ok(slot);
            }
        }
        self.take(bytes)
    }

    /// `give_back` into `cache`: D-749's deep release first (by
    /// `watermark`, as in [`give_back`](Self::give_back)), then the slot
    /// is kept when the cache has room, else given back to the pool as
    /// `give_back` does (D-825). The slot must come from
    /// this pool and may be reused (MEM-W1-1, see [`SlotCache`]).
    pub(crate) fn give_back_cached(
        &self,
        cache: &mut SlotCache,
        mut slot: StackSlot,
        watermark: usize,
    ) {
        slot.stop_scanning();
        if cache.len() >= CACHE_SLOTS {
            self.give_back(slot, watermark);
            return;
        }
        if class_index(slot.size).is_none() {
            fatal(format_args!(
                "a stack slot of {} bytes is not a class",
                slot.size
            ));
        }
        let warm_top = slot.warm_top(self.page);
        if slot.went_deep(watermark, warm_top) {
            count(&self.counters.deep_released);
            slot.release_deep(warm_top);
        }
        if let Some(entry) = cache.slots.iter_mut().find(|entry| entry.is_none()) {
            *entry = Some(slot);
        } else {
            // Not reached: the cache had room. Its deep pages are released,
            // so the pool takes it as one no fiber ran on.
            self.give_back(slot, usize::MAX);
        }
    }

    /// Gives every cached slot back to the pool (D-825).
    /// Their deep pages are released already, so each goes back as a slot
    /// no fiber ran on: warm while the class keeps fewer than
    /// [`FREE_KEEP`], else released whole.
    pub(crate) fn drain_cache(&self, cache: &mut SlotCache) {
        for entry in &mut cache.slots {
            if let Some(slot) = entry.take() {
                self.give_back(slot, usize::MAX);
            }
        }
    }

    /// Takes a slot out of use for the rest of the process, for a slot
    /// that something may still point into, such as the frames of a
    /// context parked forever. Its pages stay as they are; the owner may
    /// release the dead part with [`StackSlot::release`] first.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the pool takes the slot, so the caller cannot use it again"
    )]
    pub fn quarantine(&self, slot: StackSlot) {
        if let Some(class) = class_index(slot.size).and_then(|index| self.classes.get(index)) {
            let mut state = class.lock();
            state.quarantined = state.quarantined.saturating_add(1);
        }
    }

    /// The counts of the class that a request of `bytes` falls into.
    #[must_use]
    pub fn counts(&self, bytes: usize) -> Option<ClassCounts> {
        let class = class_size(bytes)
            .and_then(class_index)
            .and_then(|index| self.classes.get(index))?;
        let state = class.lock();
        Some(ClassCounts {
            regions: state.regions,
            carved: state.carved,
            free: state.warm.len().saturating_add(state.cold.len()),
            quarantined: state.quarantined,
        })
    }
}

/// Mapping, protecting and releasing pages.
#[cfg(unix)]
mod os {
    use std::ptr::with_exposed_provenance_mut;

    use super::StackError;

    /// `MAP_NORESERVE` where the platform has it: Linux charges a writable
    /// private mapping against the commit limit without it.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    const NORESERVE: libc::c_int = libc::MAP_NORESERVE;
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    const NORESERVE: libc::c_int = 0;

    /// The size of a page.
    pub(super) fn page_size() -> usize {
        // SAFETY: `sysconf` has no preconditions.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(size)
            .ok()
            .filter(|size| size.is_power_of_two())
            .unwrap_or(4096)
    }

    /// Maps a fresh region of `len` bytes, readable and writable, and
    /// returns its address with its provenance exposed.
    pub(super) fn map(len: usize) -> Result<usize, StackError> {
        // SAFETY: an anonymous mapping at an address of the kernel's
        // choice touches no existing memory.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON | NORESERVE,
                -1,
                0,
            )
        };
        if base == libc::MAP_FAILED || base.is_null() {
            return Err(StackError::OutOfMemory { bytes: len });
        }
        // D-761: no transparent huge pages on fiber stacks, or writing a
        // slot's top pages would make a whole 2 MiB range resident. The
        // result is ignored: kernels without them refuse with `EINVAL`.
        // Releases with `MADV_DONTNEED` keep the region's flag.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: advice on the region just mapped, which nothing uses yet;
        // it changes no contents.
        unsafe {
            libc::madvise(base, len, libc::MADV_NOHUGEPAGE)
        };
        Ok(base.expose_provenance())
    }

    /// Unmaps a region that never handed out a slot.
    ///
    /// # Safety
    ///
    /// Nothing points into `[base, base + len)`.
    pub(super) unsafe fn unmap(base: usize, len: usize) {
        // SAFETY: forwarded from the caller; a failure leaves the region
        // mapped, which is harmless.
        unsafe { libc::munmap(with_exposed_provenance_mut(base), len) };
    }

    /// Makes `[address, address + len)` inaccessible; false on failure.
    pub(super) fn protect_none(address: usize, len: usize) -> bool {
        // SAFETY: the range is page-aligned inside a region of this pool
        // that nothing has used yet: a fresh region's lowest page or a
        // fresh slot's.
        unsafe { libc::mprotect(with_exposed_provenance_mut(address), len, libc::PROT_NONE) == 0 }
    }

    /// Makes a slot that is fresh or was released whole usable; returns its
    /// lowest usable address. All of a region is, from the start.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "Windows commits memory here, which can fail"
    )]
    pub(super) fn open(usable: usize, _committed: usize, _top: usize) -> Result<usize, StackError> {
        Ok(usable)
    }

    /// Never reached: all of a region is writable from the start.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "Windows commits memory here, which can fail"
    )]
    pub(super) fn commit(_usable: usize, _low: usize, _committed: usize) -> Result<(), StackError> {
        Ok(())
    }

    /// Releases the pages of a slot from `usable` up to `warm_top`; returns
    /// the slot's lowest usable address.
    pub(super) fn release_deep(usable: usize, _committed: usize, warm_top: usize) -> usize {
        if warm_top > usable {
            release(usable, warm_top.wrapping_sub(usable));
        }
        usable
    }

    /// Releases every page of a slot; returns its lowest usable address.
    pub(super) fn release_whole(
        usable: usize,
        committed: usize,
        _block: usize,
        top: usize,
    ) -> usize {
        release_deep(usable, committed, top)
    }

    /// Gives the memory of `[address, address + len)`, page-aligned and
    /// inside a region, back to the operating system. The pages stay
    /// mapped and read as zero.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) fn release(address: usize, len: usize) {
        // SAFETY: the callers pass page-aligned ranges of slots that hold
        // nothing live. `MADV_DONTNEED` on a private anonymous mapping
        // frees the pages at once and zero-fills them on the next touch.
        // A failure leaves the pages resident, which is harmless.
        unsafe {
            libc::madvise(
                with_exposed_provenance_mut(address),
                len,
                libc::MADV_DONTNEED,
            )
        };
    }

    /// Gives the memory of `[address, address + len)`, page-aligned and
    /// inside a region, back to the operating system. The pages stay
    /// mapped and read as zero.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub(super) fn release(address: usize, len: usize) {
        let target = with_exposed_provenance_mut::<libc::c_void>(address);
        // SAFETY: the callers pass page-aligned ranges of slots that hold
        // nothing live. A fresh private anonymous mapping with the region's
        // protection replaces them, which frees their memory at once
        // (`MADV_FREE` is lazy on macOS; M1's trick, D-677).
        let result = unsafe {
            libc::mmap(
                target,
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | NORESERVE,
                -1,
                0,
            )
        };
        if result != target {
            // A failed `MAP_FIXED` may leave a hole, and regions must stay
            // mapped (I-8).
            crate::panic::fatal(format_args!(
                "cannot release {len} bytes of a stack region: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
}

/// Reserving, committing and decommitting pages (D-3146).
#[cfg(windows)]
mod os {
    use std::ptr::with_exposed_provenance_mut;
    use std::sync::OnceLock;

    use windows_sys::Win32::System::Memory::{
        DiscardVirtualMemory, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_GUARD,
        PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    use super::{INITIAL_COMMIT, StackError};

    /// The size of a page.
    pub(super) fn page_size() -> usize {
        static PAGE: OnceLock<usize> = OnceLock::new();
        *PAGE.get_or_init(|| {
            let mut info = SYSTEM_INFO::default();
            // SAFETY: `info` is valid for the write.
            unsafe { GetSystemInfo(&raw mut info) };
            usize::try_from(info.dwPageSize)
                .ok()
                .filter(|size| size.is_power_of_two())
                .unwrap_or(4096)
        })
    }

    /// Reserves a region of `len` bytes, none of them accessible, and
    /// returns its address with its provenance exposed.
    pub(super) fn map(len: usize) -> Result<usize, StackError> {
        // SAFETY: a reservation at an address of the system's choice touches
        // no existing memory.
        let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_READWRITE) };
        if base.is_null() {
            return Err(StackError::OutOfMemory { bytes: len });
        }
        Ok(base.expose_provenance())
    }

    /// Unmaps a region that never handed out a slot.
    ///
    /// # Safety
    ///
    /// Nothing points into `[base, base + len)`.
    pub(super) unsafe fn unmap(base: usize, _len: usize) {
        // SAFETY: forwarded from the caller; a release names the whole
        // reservation by its base. A failure leaves the region reserved,
        // which is harmless.
        unsafe { VirtualFree(with_exposed_provenance_mut(base), 0, MEM_RELEASE) };
    }

    /// Nothing to do: a page that is only reserved is inaccessible, and a
    /// guard page at the bottom of a slot is never committed.
    pub(super) fn protect_none(_address: usize, _len: usize) -> bool {
        true
    }

    /// Commits `[address, address + len)` with `protection`; false on
    /// failure. Pages that are committed already get the protection and keep
    /// their contents.
    fn commit_pages(address: usize, len: usize, protection: PAGE_PROTECTION_FLAGS) -> bool {
        // SAFETY: the callers pass page-aligned ranges of slots that no code
        // runs on.
        let committed = unsafe {
            VirtualAlloc(
                with_exposed_provenance_mut(address),
                len,
                MEM_COMMIT,
                protection,
            )
        };
        !committed.is_null()
    }

    /// Makes the page below `committed` the guard page that Windows grows
    /// the stack at, unless the slot ends there; false on failure.
    fn guard_below(usable: usize, committed: usize) -> bool {
        let page = page_size();
        let guard = committed.wrapping_sub(page);
        guard < usable || commit_pages(guard, page, PAGE_READWRITE | PAGE_GUARD)
    }

    /// Commits the top [`INITIAL_COMMIT`] of a slot that is fresh or was
    /// released whole, and its guard page; returns its lowest usable address.
    pub(super) fn open(usable: usize, committed: usize, top: usize) -> Result<usize, StackError> {
        let initial = top.wrapping_sub(INITIAL_COMMIT);
        if initial >= committed {
            // Never decommitted below it: a control block of that size.
            return if guard_below(usable, committed) {
                Ok(committed)
            } else {
                Err(StackError::OutOfMemory { bytes: page_size() })
            };
        }
        commit(usable, initial, committed)?;
        Ok(initial)
    }

    /// Commits a slot from `committed` down to `low`, page-aligned, and moves
    /// its guard page below that.
    pub(super) fn commit(usable: usize, low: usize, committed: usize) -> Result<(), StackError> {
        let len = committed.wrapping_sub(low);
        if commit_pages(low, len, PAGE_READWRITE) && guard_below(usable, low) {
            Ok(())
        } else {
            Err(StackError::OutOfMemory { bytes: len })
        }
    }

    /// Releases the pages of a slot below `warm_top`, where nothing is live,
    /// and moves its guard page up; returns its lowest usable address.
    pub(super) fn release_deep(usable: usize, committed: usize, warm_top: usize) -> usize {
        if committed >= warm_top {
            return committed;
        }
        decommit_below(usable, committed, warm_top);
        if !guard_below(usable, warm_top) {
            failed("guard", page_size());
        }
        warm_top
    }

    /// Releases every page of a slot, where nothing is live; returns its
    /// lowest usable address, `block`. The pages from there up, those of the
    /// control block, stay committed, so that a stale pointer to it reads
    /// memory (I-8), but only their memory is given back and what they read
    /// as is unspecified. The slot has no guard page until [`open`].
    pub(super) fn release_whole(
        usable: usize,
        committed: usize,
        block: usize,
        top: usize,
    ) -> usize {
        let block = block.max(committed);
        decommit_below(usable, committed, block);
        // SAFETY: committed pages of a slot that hold nothing live. A
        // failure leaves them resident, which is harmless.
        unsafe {
            DiscardVirtualMemory(with_exposed_provenance_mut(block), top.wrapping_sub(block))
        };
        block
    }

    /// Decommits a slot below `end`, its guard page included.
    fn decommit_below(usable: usize, committed: usize, end: usize) {
        let low = committed.wrapping_sub(page_size()).max(usable);
        decommit(low, end.wrapping_sub(low));
    }

    /// Gives the memory of `[address, address + len)`, page-aligned and in
    /// the committed part of a slot, back to the operating system. The pages
    /// are committed again, and read as zero.
    pub(super) fn release(address: usize, len: usize) {
        decommit(address, len);
        if !commit_pages(address, len, PAGE_READWRITE) {
            failed("commit", len);
        }
    }

    /// Decommits `[address, address + len)`, page-aligned.
    fn decommit(address: usize, len: usize) {
        // SAFETY: the callers pass page-aligned ranges of slots that hold
        // nothing live, inside a region, which stays reserved.
        if unsafe { VirtualFree(with_exposed_provenance_mut(address), len, MEM_DECOMMIT) } == 0 {
            failed("release", len);
        }
    }

    /// Ends the process: a slot without its pages or its guard page cannot
    /// run a fiber.
    fn failed(what: &str, len: usize) -> ! {
        crate::panic::fatal(format_args!(
            "cannot {what} {len} bytes of a stack region: {}",
            std::io::Error::last_os_error()
        ))
    }
}

/// The browser: there are no regions, and [`StackPool::take`] fails
/// with [`StackError::Unsupported`].
#[cfg(not(any(unix, windows)))]
mod os {
    use super::StackError;

    /// The size of a page.
    pub(super) fn page_size() -> usize {
        4096
    }

    /// Always fails: there are no stack regions here.
    pub(super) fn map(_len: usize) -> Result<usize, StackError> {
        Err(StackError::Unsupported)
    }

    /// Never reached: no region is ever mapped.
    pub(super) unsafe fn unmap(_base: usize, _len: usize) {}

    /// Never reached: no region is ever mapped.
    pub(super) fn protect_none(_address: usize, _len: usize) -> bool {
        false
    }

    /// Never reached: no region is ever mapped.
    pub(super) fn open(
        _usable: usize,
        _committed: usize,
        _top: usize,
    ) -> Result<usize, StackError> {
        Err(StackError::Unsupported)
    }

    /// Never reached: no region is ever mapped.
    pub(super) fn commit(_usable: usize, _low: usize, _committed: usize) -> Result<(), StackError> {
        Err(StackError::Unsupported)
    }

    /// Never reached: no region is ever mapped.
    pub(super) fn release_deep(usable: usize, _committed: usize, _warm_top: usize) -> usize {
        usable
    }

    /// Never reached: no region is ever mapped.
    pub(super) fn release_whole(
        usable: usize,
        _committed: usize,
        _block: usize,
        _top: usize,
    ) -> usize {
        usable
    }

    /// Never reached: no region is ever mapped.
    pub(super) fn release(_address: usize, _len: usize) {}
}

#[cfg(test)]
mod tests;
