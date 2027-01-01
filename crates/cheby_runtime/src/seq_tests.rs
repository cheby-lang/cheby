//! Tests of the `std::seq` kernels (D-3285): a cell's versions, what it owns,
//! and the release of a long chain of cells.

use std::ptr;
use std::sync::Arc;

use super::*;
use crate::alloc::{Domain, with_domain};
use crate::values::{int_word, nil, string, tuple};

/// The version and the state of `cell`, the state owned.
fn read(cell: Word) -> (i64, Word) {
    // SAFETY: a live cell, borrowed.
    let pair = unsafe { cheby_seq_sys_state(ptr::null_mut(), cell) };
    // SAFETY: a live tuple that the test owns.
    let parts = unsafe { values::read_tuple(pair) };
    let [version, state] = parts[..] else {
        panic!("a pair")
    };
    // SAFETY: live words of a live tuple, which is dropped once the state has
    // a reference of its own.
    unsafe {
        rc::dup(state);
        let version = values::word_to_i64(version);
        rc::drop(pair);
        (version, state)
    }
}

fn release(words: impl IntoIterator<Item = Word>) {
    for word in words {
        // SAFETY: tests release the references they own.
        unsafe { rc::drop(word) };
    }
}

/// Only the caller that read the current version replaces the state, and the
/// cell holds one reference to what it keeps.
#[test]
fn a_state_is_replaced_only_at_its_version() {
    let domain = Domain::new();
    with_domain(Arc::clone(&domain), || {
        let (first, second, third) = (string("first"), string("second"), string("third"));
        // SAFETY: live values, borrowed for each call; no gate is needed.
        unsafe {
            let cell = cheby_seq_sys_cell(ptr::null_mut(), first);
            assert!(cheby_seq_sys_replace(cell, 0, second, nil()));
            assert!(!cheby_seq_sys_replace(cell, 0, third, nil()));
            let (version, state) = read(cell);
            assert_eq!((version, values::str_of(state)), (1, "second"));
            release([state, cell, first, second, third]);
        }
    });
    assert_eq!(domain.live_objects(), 0);
}

/// Each cell of a remembered sequence holds the next one, so dropping the
/// first frees them all, without a stack frame per cell (D-703).
#[test]
fn a_long_chain_of_cells_is_freed() {
    let length: i64 = if cfg!(miri) { 50 } else { 200_000 };
    let domain = Domain::new();
    with_domain(Arc::clone(&domain), || {
        let mut chain = nil();
        for n in 0..length {
            let state = tuple(&[int_word(n), chain]);
            // SAFETY: a live tuple, borrowed; the cell takes its own
            // reference.
            chain = unsafe { cheby_seq_sys_cell(ptr::null_mut(), state) };
            release([state]);
        }
        release([chain]);
    });
    assert_eq!(domain.live_objects(), 0);
}
