//! Tests of `std::bigint`'s kernels: against `i128` where values fit it,
//! and by identities (`q * b + r == a`, `parse(show(x)) == x`, Karatsuba
//! against schoolbook) beyond, with Rust's correctly rounded
//! `f64::from_str` as the reference of `to_f64`.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "tests compare with plain i128 arithmetic and Rust's own conversions"
)]

use std::cmp::Ordering;

use proptest::prelude::*;

use super::kernels::{
    self, Division, SAFE, Value, divide, find_all, gcd, order, parse, product, sum, text, to_digits,
};
use super::limbs;
use crate::abi::Word;
use crate::num::tests::{no_leaks, take_string, with_text};
use crate::{rc, values};

/// The value of an `i128`.
fn of(n: i128) -> Value {
    let m = n.unsigned_abs();
    Value::new(n < 0, vec![m as u64, (m >> 64) as u64])
}

/// The `i128` of a value that fits one.
fn back(v: &Value) -> i128 {
    let mut m: u128 = 0;
    for (i, &limb) in v.magnitude.iter().enumerate() {
        assert!(i < 2, "the value does not fit an i128");
        m |= u128::from(limb) << (64 * i);
    }
    if v.negative { -(m as i128) } else { m as i128 }
}

/// The floored quotient and remainder of `a / b`.
fn floored(a: i128, b: i128) -> (i128, i128) {
    let (q, r) = (a / b, a % b);
    if r != 0 && (r < 0) != (b < 0) {
        (q - 1, r + b)
    } else {
        (q, r)
    }
}

/// Schoolbook `a * b`, the reference for Karatsuba's method.
fn reference_mul(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = vec![0_u64; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry: u128 = 0;
        for (j, &y) in b.iter().enumerate() {
            let t = u128::from(x) * u128::from(y) + u128::from(out[i + j]) + carry;
            out[i + j] = t as u64;
            carry = t >> 64;
        }
        out[i + b.len()] = carry as u64;
    }
    limbs::normalize(&mut out);
    out
}

/// Random magnitudes of up to `max` limbs.
fn magnitude(max: usize) -> impl Strategy<Value = Vec<u64>> {
    prop::collection::vec(any::<u64>(), 0..=max).prop_map(|mut v| {
        limbs::normalize(&mut v);
        v
    })
}

proptest! {
    #[test]
    fn arithmetic_matches_i128(a: i64, b: i64) {
        let (x, y) = (i128::from(a), i128::from(b));
        prop_assert_eq!(back(&sum(&of(x), &of(y))), x + y);
        prop_assert_eq!(back(&product(&of(x), &of(y))), x * y);
        prop_assert_eq!(order(&of(x), &of(y)), x.cmp(&y));
        if b != 0 {
            let (fq, fr) = floored(x, y);
            prop_assert_eq!(back(&divide(&of(x), &of(y), Division::Div)), x / y);
            prop_assert_eq!(back(&divide(&of(x), &of(y), Division::Rem)), x % y);
            prop_assert_eq!(back(&divide(&of(x), &of(y), Division::FloorDiv)), fq);
            prop_assert_eq!(back(&divide(&of(x), &of(y), Division::Modulo)), fr);
        }
    }

    #[test]
    fn division_of_i128_matches(a: i128, b: i128) {
        prop_assume!(b != 0 && a != i128::MIN);
        prop_assert_eq!(back(&divide(&of(a), &of(b), Division::Div)), a / b);
        prop_assert_eq!(back(&divide(&of(a), &of(b), Division::Rem)), a % b);
    }

    #[test]
    fn gcd_matches_euclid(a: i64, b: i64) {
        let (mut x, mut y) = (i128::from(a).abs(), i128::from(b).abs());
        while y != 0 {
            (x, y) = (y, x % y);
        }
        prop_assert_eq!(back(&gcd(&of(i128::from(a)), &of(i128::from(b)))), x);
    }

    #[test]
    fn division_rebuilds_big_dividends(a in magnitude(12), b in magnitude(6)) {
        prop_assume!(!b.is_empty());
        let (q, r) = limbs::div_rem(&a, &b);
        prop_assert_eq!(limbs::cmp(&r, &b), Ordering::Less);
        prop_assert_eq!(limbs::add(&limbs::mul(&q, &b), &r), a);
    }

    #[test]
    fn burnikel_ziegler_matches_knuth(
        a in magnitude(90),
        b in magnitude(40),
        threshold in 2_usize..6,
    ) {
        prop_assume!(!b.is_empty());
        let (q, r) = limbs::div_rem_from(&a, &b, threshold);
        prop_assert_eq!(limbs::cmp(&r, &b), Ordering::Less);
        prop_assert_eq!(&limbs::add(&limbs::mul(&q, &b), &r), &a);
        prop_assert_eq!((q, r), limbs::div_rem_from(&a, &b, usize::MAX));
    }

    #[test]
    fn divide_and_conquer_text_matches_chunks(
        a in magnitude(40),
        base in 2_u64..=36,
        threshold in 2_usize..5,
    ) {
        let written = limbs::to_text_from(&a, base, threshold);
        prop_assert_eq!(&written, &limbs::to_text_from(&a, base, usize::MAX));
        prop_assert_eq!(limbs::parse_from(&written, base, threshold), Some(a));
    }

    #[test]
    fn divide_and_conquer_parse_keeps_leading_zeros_and_rejects(
        a in magnitude(20),
        zeros in 0_usize..80,
        base in 2_u64..=36,
    ) {
        let mut written = vec![b'0'; zeros];
        written.extend(limbs::to_text(&a, base));
        prop_assert_eq!(limbs::parse_from(&written, base, 2), Some(a));
        let at = written.len() / 2;
        written.insert(at, b'_');
        prop_assert_eq!(limbs::parse_from(&written, base, 2), None);
    }

    #[test]
    fn karatsuba_matches_schoolbook(a in magnitude(140), b in magnitude(100)) {
        prop_assert_eq!(limbs::mul(&a, &b), reference_mul(&a, &b));
    }

    #[test]
    fn text_round_trips(a in magnitude(10), negative: bool, base in 2_u64..=36) {
        let v = Value::new(negative, a);
        let written = text(&v, base);
        prop_assert_eq!(parse(written.as_bytes(), base), Some(v));
    }

    #[test]
    fn text_matches_i128(n: i128) {
        prop_assert_eq!(text(&of(n), 10), n.to_string());
        let hex = if n < 0 { format!("-{:x}", n.unsigned_abs()) } else { format!("{n:x}") };
        prop_assert_eq!(text(&of(n), 16), hex);
    }

    #[test]
    fn to_f64_matches_from_str(a in magnitude(17)) {
        let decimal = text(&Value::new(false, a.clone()), 10);
        prop_assert_eq!(limbs::to_f64(&a), decimal.parse::<f64>().unwrap_or(f64::NAN));
    }

    #[test]
    fn to_f64_matches_i128_casts(n: u128) {
        prop_assert_eq!(limbs::to_f64(&of(n as i128 & i128::MAX).magnitude), (n & (u128::MAX >> 1)) as f64);
    }

    #[test]
    fn bytes_round_trip(a in magnitude(5), negative: bool) {
        let v = Value::new(negative, a);
        prop_assert_eq!(Value::decode(&v.encode()), v);
    }
}

/// A value of thousands of limbs takes the divide-and-conquer paths with
/// their real thresholds: `7^40000` has 1755 limbs and 33,804 decimal
/// digits.
#[test]
fn large_values_round_trip_through_text_and_division() {
    let big = limbs::pow(&[7], 40_000);
    assert!(big.len() > limbs::PARSE && big.len() > 4 * limbs::BURNIKEL_ZIEGLER);
    let decimal = limbs::to_text(&big, 10);
    assert_eq!(decimal.len(), 33_804);
    assert_eq!(decimal, limbs::to_text_from(&big, 10, usize::MAX));
    assert_eq!(limbs::parse(&decimal, 10), Some(big.clone()));
    let divisor = limbs::pow(&[3], 30_000);
    let (q, r) = limbs::div_rem(&big, &divisor);
    assert_eq!(
        (q.clone(), r.clone()),
        limbs::div_rem_from(&big, &divisor, usize::MAX)
    );
    assert_eq!(limbs::add(&limbs::mul(&q, &divisor), &r), big);
}

#[test]
fn to_f64_rounds_ties_to_even_and_overflows() {
    // 2^53 + 1 is a tie between 2^53 and 2^53 + 2: even is 2^53.
    assert_eq!(limbs::to_f64(&[(1 << 53) + 1]), 9_007_199_254_740_992.0);
    // 2^53 + 3 ties up to 2^53 + 4.
    assert_eq!(limbs::to_f64(&[(1 << 53) + 3]), 9_007_199_254_740_996.0);
    let huge = limbs::pow(&[2], 1024);
    assert_eq!(limbs::to_f64(&huge), f64::INFINITY);
    let largest = limbs::sub(&huge, &limbs::pow(&[2], 971));
    assert_eq!(limbs::to_f64(&largest), f64::MAX);
    // Halfway between f64::MAX and 2^1024 is a tie, which goes to the even
    // 2^1024: infinity. Just below it rounds down to f64::MAX.
    let halfway = limbs::sub(&huge, &limbs::pow(&[2], 970));
    assert_eq!(limbs::to_f64(&limbs::sub(&halfway, &[1])), f64::MAX);
    assert_eq!(limbs::to_f64(&halfway), f64::INFINITY);
    assert_eq!(limbs::to_f64(&[]), 0.0);
}

#[test]
fn small_is_the_portable_range() {
    let safe = i64::try_from(SAFE).unwrap();
    assert_eq!(of(i128::from(safe)).small(), Some(safe));
    assert_eq!(of(-i128::from(safe)).small(), Some(-safe));
    assert_eq!(of(i128::from(safe) + 1).small(), None);
    assert_eq!(of(i128::from(i64::MIN)).to_i64(), Some(i64::MIN));
    assert_eq!(of(i128::from(i64::MIN) - 1).to_i64(), None);
    assert_eq!(of(i128::from(u64::MAX)).to_u64(), Some(u64::MAX));
    assert_eq!(of(-1).to_u64(), None);
}

#[test]
fn parse_takes_an_optional_minus_and_digits() {
    assert_eq!(parse(b"-007", 10), Some(of(-7)));
    assert_eq!(parse(b"-0", 10), Some(of(0)));
    for bad in [&b""[..], b"-", b"+1", b" 1", b"1_000", b"0x1"] {
        assert_eq!(parse(bad, 10), None, "{}", String::from_utf8_lossy(bad));
    }
    assert_eq!(parse(b"zZ", 36), Some(of(35 * 36 + 35)));
    assert_eq!(parse(b"1", 37), None);
    assert_eq!(parse(b"1", 1), None);
}

#[test]
fn find_all_follows_int_find_all() {
    let found = |text: &str| -> Vec<i128> { find_all(text.as_bytes()).iter().map(back).collect() };
    assert_eq!(found("p=3,-4 v=12"), [3, -4, 12]);
    assert_eq!(found("x=-5..-3"), [-5, -3]);
    assert_eq!(found("2-4,6-8"), [2, 4, 6, 8]);
    assert_eq!(found("1--2"), [1, -2]);
    assert_eq!(found("a-b-3"), [-3]);
    assert_eq!(found("+5 -6"), [5, -6]);
    assert_eq!(found("٣ 4"), [4]);
    assert_eq!(found("٣-4"), [-4]);
    assert_eq!(found("-"), Vec::<i128>::new());
    assert_eq!(
        found("99999999999999999999999"),
        [99_999_999_999_999_999_999_999]
    );
}

#[test]
fn to_digits_reads_the_magnitude() {
    assert_eq!(to_digits(&of(-120)), [1, 2, 0]);
    assert_eq!(to_digits(&of(0)), [0]);
}

#[test]
fn pow_squares_by_halves() {
    assert_eq!(
        back(&Value::new(false, limbs::pow(&[3], 40))),
        3_i128.pow(40)
    );
    assert_eq!(limbs::pow(&[], 0), vec![1]);
    assert_eq!(limbs::pow(&[], 5), Vec::<u64>::new());
    assert_eq!(limbs::bit_length(&limbs::pow(&[2], 1000)), 1001);
}

/// Reads and frees an owned `Result<Int, Bytes>` word as a value.
fn take_big(word: Word) -> Value {
    // SAFETY: an owned, live `Result`; its payload is read before the
    // word is dropped.
    unsafe {
        let value = match values::read_result(word) {
            Ok(small) => Value::from_i64(values::word_to_i64(small)),
            Err(big) => Value::decode(values::bytes_of(big)),
        };
        rc::drop(word);
        value
    }
}

/// Calls `kernel` with a temporary `Bytes` argument, which it borrows.
fn with_bytes<R>(data: &[u8], kernel: impl FnOnce(Word) -> R) -> R {
    let word = values::bytes(data);
    let result = kernel(word);
    // SAFETY: the test's own reference.
    unsafe { rc::drop(word) };
    result
}

/// `kernel` called with the canonical bytes of `n` and of nothing, which
/// the kernel borrows.
fn with_operands<R>(n: &Value, kernel: impl FnOnce(Word, Word) -> R) -> R {
    with_bytes(&n.encode(), |big| {
        with_bytes(&[], |empty| kernel(big, empty))
    })
}

#[test]
fn kernels_take_small_and_big_operands_without_leaks() {
    no_leaks(|| {
        let big = of(1 << 70);
        let total = with_operands(&big, |b, empty| {
            // SAFETY: both words are live `Bytes` for the call.
            take_big(unsafe { kernels::cheby_bigint_add(5, empty, 0, b) })
        });
        assert_eq!(back(&total), (1 << 70) + 5);
        // A result within ±(2⁵³−1) is a `Small`, an `Ok`.
        let difference = with_operands(&big, |b, _| {
            // SAFETY: `b` is a live `Bytes` for the call.
            unsafe { kernels::cheby_bigint_sub(0, b, 0, b) }
        });
        // SAFETY: an owned, live `Result`.
        let small = unsafe { values::read_result(difference) }.is_ok();
        assert!(small);
        // SAFETY: the test's own reference.
        unsafe { rc::drop(difference) };
        let shown = with_operands(&big, |b, _| {
            // SAFETY: `b` is a live `Bytes` for the call.
            take_string(unsafe { kernels::cheby_bigint_show(0, b) })
        });
        assert_eq!(shown, "1180591620717411303424");
        let parsed = with_text("-1180591620717411303424", |text| {
            // SAFETY: `text` is a live `String` for the call.
            unsafe { kernels::cheby_bigint_parse_base(text, 10) }
        });
        // SAFETY: an owned `Result` whose `Ok` holds a `Result<Int, Bytes>`,
        // which takes a reference of its own before the outer one goes.
        let inner = unsafe {
            let inner = values::read_result(parsed).unwrap();
            rc::dup(inner);
            rc::drop(parsed);
            inner
        };
        assert_eq!(back(&take_big(inner)), -(1 << 70));
        let unsigned = take_big(kernels::cheby_bigint_from_u64(u64::MAX));
        assert_eq!(back(&unsigned), i128::from(u64::MAX));
        assert_eq!(back(&take_big(kernels::cheby_bigint_from_int(7))), 7);
        let as_float = with_operands(&big, |b, _| {
            // SAFETY: `b` is a live `Bytes` for the call.
            unsafe { kernels::cheby_bigint_to_float(0, b) }
        });
        assert_eq!(as_float, 1_180_591_620_717_411_303_424.0);
        let found = with_text("a 1 b 99999999999999999999", |text| {
            // SAFETY: `text` is a live `String` for the call.
            unsafe { kernels::cheby_bigint_find_all(text) }
        });
        // SAFETY: the test's own reference to the list.
        unsafe { rc::drop(found) };
    });
}
