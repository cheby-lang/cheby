//! The table of a program's layouts for debuggers (D-2481, D-3218), which
//! the formatters of `cheby_link`'s `debuggers/` read: [`fill`] writes it
//! when an executable installs its image, and nothing in the runtime reads
//! it.
//!
//! An object holds the id of its layout and nothing else about it. The names
//! of a program's constructors and fields are in its module records, and the
//! ids are given out when it starts, so a debugger would have to search
//! every record for one. The table has one entry per id instead, from
//! [`abi::layout::FIRST_USER`] on:
//!
//! ```text
//! cheby_rt_debug_layouts:  0 the number of entries  8 the entries
//! an entry of 24 bytes:    0 the strings of the module record, or 0
//!                          8 the constructor (image::CtorEntry), or 0
//!                         16 the offset of the name in the strings
//! ```
//!
//! A value of an external type has no constructor, and its name is the
//! type's. `std::secret`'s has none either, so that a debugger does not
//! show what the program's own output hides (D-1902). A JIT's program has no
//! table: no debugger has symbols for its code.

use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use super::{CtorEntry, ModuleRecord, string};
use crate::abi::{self, LayoutId};
use crate::layout;

/// The type whose values the table names without their fields.
const SECRET: &str = "std::secret::Secret";

/// The table (module documentation).
#[repr(C)]
#[derive(Debug)]
pub struct DebugLayouts {
    len: AtomicUsize,
    entries: AtomicPtr<DebugLayout>,
}

/// An entry of [`DebugLayouts`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DebugLayout {
    strings: *const u8,
    ctor: *const CtorEntry,
    name: u64,
}

/// An id that no record of the program has.
const NO_LAYOUT: DebugLayout = DebugLayout {
    strings: ptr::null(),
    ctor: ptr::null(),
    name: 0,
};

/// Empty until the program's image is installed.
#[unsafe(no_mangle)]
pub static cheby_rt_debug_layouts: DebugLayouts = DebugLayouts {
    len: AtomicUsize::new(0),
    entries: AtomicPtr::new(ptr::null_mut()),
};

/// Fills the table from the records of the program, which it never frees. A
/// table that is not what the records' documentation says is left out: the
/// records were checked when they were registered.
///
/// # Safety
///
/// Every record was registered, so its layout words hold their ids, and its
/// tables and words are live as long as the process.
pub(crate) unsafe fn fill(records: &[&ModuleRecord]) {
    // SAFETY: forwarded from the caller.
    let entries = unsafe { entries(records) };
    let len = entries.len();
    let entries = Box::leak(entries.into_boxed_slice()).as_mut_ptr();
    // A debugger may stop the program between the two: the entries first.
    cheby_rt_debug_layouts
        .entries
        .store(entries, Ordering::Release);
    cheby_rt_debug_layouts.len.store(len, Ordering::Release);
}

/// The entries for `records`.
///
/// # Safety
///
/// As [`fill`].
unsafe fn entries(records: &[&ModuleRecord]) -> Vec<DebugLayout> {
    let mut out: Vec<DebugLayout> = Vec::new();
    let mut put = |id: LayoutId, entry: DebugLayout| {
        let at = id
            .checked_sub(abi::layout::FIRST_USER)
            .and_then(|at| usize::try_from(at).ok());
        let Some(at) = at else { return };
        if out.len() <= at {
            out.resize(at.saturating_add(1), NO_LAYOUT);
        }
        if let Some(place) = out.get_mut(at) {
            *place = entry;
        }
    };
    for record in records {
        let strings = record.strings.ptr;
        let text = |offset| {
            record
                .strings
                .items()
                .and_then(|strings| string(strings, offset))
        };
        for ty in record.types.items().unwrap_or_default() {
            let secret = text(ty.name) == Some(SECRET);
            for ctor in ty.ctors.items().unwrap_or_default() {
                // SAFETY: a registered layout word, live and aligned, which
                // registration wrote.
                let header = unsafe { ctor.layout_word.read() };
                put(
                    abi::header_layout(header),
                    DebugLayout {
                        strings,
                        ctor: if secret { ptr::null() } else { ctor },
                        name: u64::from(ctor.ctor_name),
                    },
                );
            }
        }
        for external in record.externals.items().unwrap_or_default() {
            if let Some(id) = layout::external_by_key(external.type_key) {
                put(
                    id,
                    DebugLayout {
                        strings,
                        ctor: ptr::null(),
                        name: u64::from(external.type_name),
                    },
                );
            }
        }
    }
    out
}

#[cfg(not(target_family = "wasm"))]
const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(DebugLayouts, len) == 0);
    assert!(offset_of!(DebugLayouts, entries) == 8);
    assert!(size_of::<DebugLayout>() == 24);
    assert!(offset_of!(DebugLayout, strings) == 0);
    assert!(offset_of!(DebugLayout, ctor) == 8);
    assert!(offset_of!(DebugLayout, name) == 16);
};
