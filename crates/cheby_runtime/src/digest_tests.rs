//! Tests of the `std::digest` kernels (D-2130 to D-2136): the standard
//! vectors through the C entry points, a hasher updated in place at count
//! one and copied when shared, the constant-time comparison and CRC32.

use std::fmt::Write;

use super::*;
use crate::values::bytes;

/// The lowercase hex text of `data`.
fn hex(data: &[u8]) -> String {
    data.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}

/// The bytes of an owned `Bytes` result, which is then dropped.
fn take(word: Word) -> Vec<u8> {
    // SAFETY: a live `Bytes` the test owns.
    let out = unsafe { values::bytes_of(word) }.to_vec();
    // SAFETY: the test's own reference.
    unsafe { rc::drop(word) };
    out
}

#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
#[test]
fn the_kernels_give_the_standard_vectors() {
    let abc = bytes(b"abc");
    // SAFETY: live arguments, borrowed for each call.
    let sha256 = take(unsafe { cheby_digest_sys_hash(256, abc) });
    assert_eq!(
        hex(&sha256),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // SAFETY: as above.
    let sha1 = take(unsafe { cheby_digest_sys_hash(1, abc) });
    assert_eq!(hex(&sha1), "a9993e364706816aba3e25717850c26c9cd0d89d");
    let key = bytes(b"Jefe");
    let data = bytes(b"what do ya want for nothing?");
    // SAFETY: as above.
    let mac = take(unsafe { cheby_digest_sys_hmac(256, key, data) });
    assert_eq!(
        hex(&mac),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    for word in [abc, key, data] {
        // SAFETY: the test's own references.
        unsafe { rc::drop(word) };
    }
}

/// D-525 and D-2133: at count one `sys_update` returns the same handle,
/// changed; when shared it returns a new one and leaves the old state.
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
#[test]
fn update_is_in_place_only_at_count_one() {
    let a = bytes(b"a");
    let b = bytes(b"b");
    let start = cheby_digest_sys_new(1);
    // SAFETY: live arguments; the wrapper's drop of the owned hasher is
    // the test's drop below.
    let same = unsafe { cheby_digest_sys_update(ptr::null_mut(), start, a) };
    assert_eq!(same, start);
    // SAFETY: the reference the wrapper would drop.
    unsafe { rc::drop(start) };
    // SAFETY: a second reference makes the hasher shared.
    unsafe { rc::dup(same) };
    // SAFETY: live arguments.
    let other = unsafe { cheby_digest_sys_update(ptr::null_mut(), same, b) };
    assert_ne!(other, same);
    // SAFETY: live hashers, borrowed.
    let (ab, a_only) = unsafe {
        (
            take(cheby_digest_sys_finish(ptr::null_mut(), other)),
            take(cheby_digest_sys_finish(ptr::null_mut(), same)),
        )
    };
    assert_eq!(hex(&a_only), "86f7e437faa5a7fce15d1ddcb9eaeaea377667b8");
    assert_eq!(hex(&ab), "da23614e02469a0d7c7bd1bdab5c9c474b1904dc");
    for word in [same, same, other, a, b] {
        // SAFETY: the test's own references.
        unsafe { rc::drop(word) };
    }
}

#[test]
fn equal_compares_lengths_then_every_byte() {
    assert!(same_bytes(b"", b""));
    assert!(same_bytes(b"abc", b"abc"));
    assert!(!same_bytes(b"abc", b"abd"));
    assert!(!same_bytes(b"abc", b"ab"));
    assert!(!same_bytes(b"\x00", b"\x80"));
}

#[test]
fn crc32_gives_the_check_value_and_continues() {
    assert_eq!(crc32_update(0, b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32_update(0, b""), 0);
    assert_eq!(
        crc32_update(crc32_update(0, b"1234"), b"56789"),
        0xCBF4_3926
    );
    assert_eq!(CRC_TABLE[1], 0x7707_3096);
}
