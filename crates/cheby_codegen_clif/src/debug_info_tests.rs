//! Tests of the debug info of code records (D-2645, D-2646).

use crate::debug_info::{merge, scope_rows};
use crate::record::{VarLoc, VarRange};

const fn range(start: u32, end: u32, loc: VarLoc) -> VarRange {
    VarRange { start, end, loc }
}

/// D-2645: a scope row starts where the scope changes, from the
/// function's own code.
#[test]
fn debug_info_scope_rows_start_where_the_scope_changes() {
    // Locations 1 and 2 are own code, 3 and 4 in scope 1, 5 in scope 2.
    let scope = |bits: u32| match bits {
        3 | 4 => 1,
        5 => 2,
        _ => 0,
    };
    let srclocs = [(0, 1), (4, 2), (8, 3), (12, 4), (16, 5), (16, 1), (20, 3)];
    assert_eq!(scope_rows(scope, &srclocs), vec![(8, 1), (16, 0), (20, 1)]);
}

/// D-2646: the later binding of a name wins where both have a place, and
/// adjacent ranges of one place join.
// @decisions: D-2646
#[test]
fn debug_info_later_binding_wins() {
    let first = [range(0, 10, VarLoc::Reg(3)), range(10, 20, VarLoc::Reg(3))];
    let second = [range(15, 30, VarLoc::Frame(-24))];
    assert_eq!(merge(&[&first]), vec![range(0, 20, VarLoc::Reg(3))]);
    assert_eq!(
        merge(&[&first, &second]),
        vec![
            range(0, 15, VarLoc::Reg(3)),
            range(15, 30, VarLoc::Frame(-24))
        ]
    );
    // The first binding wins nowhere the second has a place.
    assert_eq!(
        merge(&[&second, &first]),
        vec![
            range(0, 20, VarLoc::Reg(3)),
            range(20, 30, VarLoc::Frame(-24))
        ]
    );
}
