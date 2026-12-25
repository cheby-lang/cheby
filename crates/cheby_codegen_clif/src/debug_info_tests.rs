//! Tests of the debug info of code records (D-2645, D-2646).

use cheby_mir::{Pos, VarScope};

use crate::debug_info::{Piece, in_scope, merge, pieces, scope_rows};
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

/// D-3227: code is cut where its position changes, a location without a
/// position keeps the one before, and a constant has its place in all the
/// code whose position is in its scope, wherever that code lies.
// @decisions: D-3227
#[test]
fn debug_info_constants_are_where_their_scope_is() {
    let line = |line| Pos { line, column: 1 };
    let position = |bits: u32| (bits != 9).then(|| line(bits));
    let srclocs = [(4, 1), (8, 2), (12, 9), (16, 2), (20, 3), (20, 4), (24, 2)];
    let cut = pieces(position, &srclocs, 32);
    let piece = |start, end, pos: u32| Piece {
        start,
        end,
        pos: (pos != 0).then(|| line(pos)),
    };
    assert_eq!(
        cut,
        [
            piece(0, 4, 0),
            piece(4, 8, 1),
            piece(8, 20, 2),
            piece(20, 24, 4),
            piece(24, 32, 2),
        ]
    );
    assert_eq!(pieces(position, &[(32, 1)], 32), [piece(0, 32, 0)]);
    assert_eq!(pieces(position, &[], 0), []);
    let seen = VarScope {
        from: line(2),
        to: line(4),
    };
    let place = VarLoc::Const(7);
    assert_eq!(
        in_scope(&cut, seen, place),
        [range(8, 20, place), range(24, 32, place)]
    );
    assert_eq!(
        in_scope(&cut, VarScope::WHOLE, place),
        [range(4, 32, place)]
    );
}
