//! Tests of the wait sites of a fiber's control block (D-858, D-2223):
//! every operation a wait site stores reads back as itself, and no other
//! byte reads as one, so no wait escapes a deadlock's judgment as no wait.

use super::WaitOp;

/// Every operation, in the order of its byte.
const ALL: [WaitOp; 12] = [
    WaitOp::Send,
    WaitOp::Receive,
    WaitOp::Join,
    WaitOp::Select,
    WaitOp::Scope,
    WaitOp::Timeout,
    WaitOp::Sleep,
    WaitOp::Accept,
    WaitOp::Connect,
    WaitOp::ReadBytes,
    WaitOp::WriteBytes,
    WaitOp::ShutdownWrite,
];

/// The place of `op` in [`ALL`], from 1. The match makes a new operation
/// fail to compile here until it has a place. Nothing makes the compiler
/// check that it is in [`ALL`] too, which is why its place sits next to
/// the list; once it is in [`ALL`], or once `from_byte` reads its byte,
/// the test below checks the other.
const fn place(op: WaitOp) -> u8 {
    match op {
        WaitOp::Send => 1,
        WaitOp::Receive => 2,
        WaitOp::Join => 3,
        WaitOp::Select => 4,
        WaitOp::Scope => 5,
        WaitOp::Timeout => 6,
        WaitOp::Sleep => 7,
        WaitOp::Accept => 8,
        WaitOp::Connect => 9,
        WaitOp::ReadBytes => 10,
        WaitOp::WriteBytes => 11,
        WaitOp::ShutdownWrite => 12,
    }
}

/// D-858, D-2223: each operation's byte is its place in [`ALL`], from 1,
/// and reads back as the operation; every byte that reads as an operation
/// is that operation's place, and as many bytes read as one as [`ALL`]
/// lists, so 0 and every byte past the last read as none.
#[test]
fn a_wait_op_reads_back_from_its_byte() {
    for (at, op) in (1_u8..).zip(ALL) {
        assert_eq!(place(op), at, "{op:?}");
        assert_eq!(op.byte(), at, "{op:?}");
        assert_eq!(WaitOp::from_byte(at), Some(op));
    }
    let mut read = 0;
    for byte in 0..=u8::MAX {
        if let Some(op) = WaitOp::from_byte(byte) {
            assert_eq!(place(op), byte, "{op:?}");
            read += 1;
        }
    }
    assert_eq!(read, ALL.len());
    assert_eq!(WaitOp::from_byte(0), None);
}

/// D-1838, D-2223: the five waits of a case's network are named by their
/// operations, and every name is different.
#[test]
fn the_waits_of_the_network_are_named_by_their_operations() {
    let names: Vec<&str> = ALL.iter().map(|op| op.name()).collect();
    assert_eq!(
        names.get(7..),
        Some(
            &[
                "net::accept",
                "net::connect",
                "net::read_bytes",
                "net::write_bytes",
                "net::shutdown_write",
            ][..]
        )
    );
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), ALL.len());
}
