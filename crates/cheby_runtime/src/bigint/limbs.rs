//! Magnitudes of `std::bigint` (D-2111): natural numbers as little-endian
//! 64-bit limbs, with no zero limb at the top, so zero is the empty
//! vector.
//!
//! - Addition and subtraction carry and borrow limb by limb.
//! - Multiplication is schoolbook below [`KARATSUBA`] limbs per operand and
//!   Karatsuba's above, splitting an operand at least twice as long as
//!   the other into pieces of the shorter one's length.
//! - Division is Knuth's algorithm D (TAOCP 4.3.1), with a one-limb
//!   divisor handled by [`div_rem_small`], and Burnikel and Ziegler's
//!   recursive division when both the divisor and the quotient have at
//!   least [`BURNIKEL_ZIEGLER`] limbs, which is O(M(n) log n) for a
//!   product of cost M(n).
//! - Text in a base goes through the largest power of the base that fits
//!   a limb, chunk by chunk for short values and by divide and conquer from
//!   [`TEXT`] limbs when writing and [`PARSE`] limbs when reading: writing
//!   divides by the squares of that power and reading multiplies by them,
//!   so both directions cost O(M(n) log n).
//!
//! Every vector whose size the inputs decide is allocated through
//! [`zeros`] or [`with_capacity`], which report a failed allocation as
//! `out of memory` (D-642, D-2108) instead of aborting the process.

use std::cmp::Ordering;

use crate::alloc;

/// The number of limbs from which both operands of a multiplication use
/// Karatsuba's method (D-2111).
pub(super) const KARATSUBA: usize = 32;

/// The number of limbs from which both the divisor and the quotient of a
/// division use Burnikel and Ziegler's method. Below it, Knuth's algorithm
/// was as fast or faster on an x86-64 machine (D-2517).
pub(super) const BURNIKEL_ZIEGLER: usize = 128;

/// The number of limbs from which text is written by divide and conquer.
pub(super) const TEXT: usize = 16;

/// The number of limbs, as chunks of digits, from which text is read by
/// divide and conquer. Multiplying a limb at a time is fast enough that the
/// split gains only above about this size.
pub(super) const PARSE: usize = 1024;

/// A vector with room for `len` limbs, or `out of memory`.
pub(super) fn with_capacity(len: usize) -> Vec<u64> {
    let mut out = Vec::new();
    if out.try_reserve_exact(len).is_err() {
        alloc::out_of_memory(u64::try_from(len).unwrap_or(u64::MAX).saturating_mul(8));
    }
    out
}

/// `len` zero limbs, or `out of memory`.
pub(super) fn zeros(len: usize) -> Vec<u64> {
    let mut out = with_capacity(len);
    out.resize(len, 0);
    out
}

/// Drops the zero limbs at the top.
pub(super) fn normalize(limbs: &mut Vec<u64>) {
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
}

/// `limbs` without its zero limbs at the top.
fn trim(limbs: &[u64]) -> &[u64] {
    let len = limbs
        .iter()
        .rposition(|&limb| limb != 0)
        .map_or(0, |top| top.saturating_add(1));
    limbs.get(..len).unwrap_or_default()
}

/// The magnitude of one limb.
pub(super) fn from_u64(n: u64) -> Vec<u64> {
    if n == 0 { Vec::new() } else { vec![n] }
}

/// The low and high limbs of a 128-bit value.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "taking the two halves of a 128-bit value is the truncation wanted"
)]
const fn split(x: u128) -> (u64, u64) {
    (x as u64, (x >> 64) as u64)
}

/// `a + b + carry`, as the low limb and the carry.
fn adc(a: u64, b: u64, carry: u64) -> (u64, u64) {
    split(
        u128::from(a)
            .wrapping_add(u128::from(b))
            .wrapping_add(u128::from(carry)),
    )
}

/// `a - b - borrow`, as the limb and the borrow (0 or 1).
fn sbb(a: u64, b: u64, borrow: u64) -> (u64, u64) {
    let (d, first) = a.overflowing_sub(b);
    let (d, second) = d.overflowing_sub(borrow);
    (d, u64::from(first || second))
}

/// `a * b + c + carry`, which always fits 128 bits, as the low limb and
/// the high one.
fn mac(a: u64, b: u64, c: u64, carry: u64) -> (u64, u64) {
    split(
        u128::from(a)
            .wrapping_mul(u128::from(b))
            .wrapping_add(u128::from(c))
            .wrapping_add(u128::from(carry)),
    )
}

/// Orders two magnitudes.
pub(super) fn cmp(a: &[u64], b: &[u64]) -> Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

/// The number of significant bits.
pub(super) fn bit_length(a: &[u64]) -> u64 {
    a.last().map_or(0, |&top| {
        let below = u64::try_from(a.len().saturating_sub(1)).unwrap_or(u64::MAX);
        below
            .saturating_mul(64)
            .saturating_add(u64::from(64_u32.saturating_sub(top.leading_zeros())))
    })
}

/// `a + b`.
pub(super) fn add(a: &[u64], b: &[u64]) -> Vec<u64> {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = with_capacity(long.len().saturating_add(1));
    let mut carry = 0;
    for (i, &x) in long.iter().enumerate() {
        let (sum, next) = adc(x, short.get(i).copied().unwrap_or(0), carry);
        out.push(sum);
        carry = next;
    }
    if carry != 0 {
        out.push(carry);
    }
    out
}

/// `a - b`, for `a >= b`.
pub(super) fn sub(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = with_capacity(a.len());
    let mut borrow = 0;
    for (i, &x) in a.iter().enumerate() {
        let (d, next) = sbb(x, b.get(i).copied().unwrap_or(0), borrow);
        out.push(d);
        borrow = next;
    }
    normalize(&mut out);
    out
}

/// Adds `src` into `dst` in place, carrying through the rest of `dst`,
/// and returns the carry out of its top.
fn add_into(dst: &mut [u64], src: &[u64]) -> u64 {
    let mut carry = 0;
    let mut rest = dst.iter_mut();
    // `src` first, so the zip takes no element of `rest` past `src`'s end.
    for (&s, d) in src.iter().zip(rest.by_ref()) {
        let (sum, next) = adc(*d, s, carry);
        *d = sum;
        carry = next;
    }
    for d in rest {
        if carry == 0 {
            break;
        }
        let (sum, next) = adc(*d, 0, carry);
        *d = sum;
        carry = next;
    }
    carry
}

/// Subtracts `src` from `dst` in place, borrowing through the rest of
/// `dst`, and returns the borrow out of its top.
fn sub_into(dst: &mut [u64], src: &[u64]) -> u64 {
    let mut borrow = 0;
    let mut rest = dst.iter_mut();
    for (&s, d) in src.iter().zip(rest.by_ref()) {
        let (diff, next) = sbb(*d, s, borrow);
        *d = diff;
        borrow = next;
    }
    for d in rest {
        if borrow == 0 {
            break;
        }
        let (diff, next) = sbb(*d, 0, borrow);
        *d = diff;
        borrow = next;
    }
    borrow
}

/// `a * b`.
pub(super) fn mul(a: &[u64], b: &[u64]) -> Vec<u64> {
    let a = trim(a);
    let b = trim(b);
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    if short.is_empty() {
        return Vec::new();
    }
    let mut out = zeros(long.len().saturating_add(short.len()));
    if short.len() < KARATSUBA {
        schoolbook(&mut out, long, short);
    } else if long.len() >= short.len().saturating_mul(2) {
        // Pieces of the shorter operand's length, each a balanced product.
        for (i, piece) in long.chunks(short.len()).enumerate() {
            let product = mul(piece, short);
            if let Some(dst) = out.get_mut(i.saturating_mul(short.len())..) {
                add_into(dst, &product);
            }
        }
    } else {
        karatsuba(&mut out, long, short);
    }
    normalize(&mut out);
    out
}

/// Adds `a * b` into `out`, which is zero and has `a.len() + b.len()`
/// limbs.
fn schoolbook(out: &mut [u64], a: &[u64], b: &[u64]) {
    for (i, &x) in a.iter().enumerate() {
        if x == 0 {
            continue;
        }
        let Some(row) = out.get_mut(i..) else {
            return;
        };
        let mut carry = 0;
        let mut cells = row.iter_mut();
        for (&y, cell) in b.iter().zip(cells.by_ref()) {
            let (low, high) = mac(x, y, *cell, carry);
            *cell = low;
            carry = high;
        }
        if let Some(cell) = cells.next() {
            *cell = carry;
        }
    }
}

/// Writes `long * short` into `out`, which is zero and has room for it,
/// for `short.len() <= long.len() < 2 * short.len()`: with `m` half of
/// `long`'s length, `z0 = a0 b0`, `z2 = a1 b1` and
/// `z1 = (a0 + a1)(b0 + b1) - z0 - z2`, placed at limbs 0, `2m` and `m`.
fn karatsuba(out: &mut [u64], long: &[u64], short: &[u64]) {
    let half = long.len() / 2;
    let (a0, a1) = long.split_at(half);
    let (b0, b1) = short.split_at(half.min(short.len()));
    let z0 = mul(a0, b0);
    let z2 = mul(a1, b1);
    let mut z1 = mul(&add(trim(a0), a1), &add(trim(b0), b1));
    z1.resize(z1.len().max(z0.len()).max(z2.len()), 0);
    sub_into(&mut z1, &z0);
    sub_into(&mut z1, &z2);
    normalize(&mut z1);
    add_into(out, &z0);
    if let Some(dst) = out.get_mut(half..) {
        add_into(dst, &z1);
    }
    if let Some(dst) = out.get_mut(half.saturating_mul(2)..) {
        add_into(dst, &z2);
    }
}

/// `a * m + carry` in place.
pub(super) fn mul_small_add(a: &mut Vec<u64>, m: u64, carry: u64) {
    let mut carry = carry;
    for limb in a.iter_mut() {
        let (low, high) = mac(*limb, m, 0, carry);
        *limb = low;
        carry = high;
    }
    if carry != 0 {
        if a.len() == a.capacity() && a.try_reserve(1).is_err() {
            alloc::out_of_memory(u64::MAX);
        }
        a.push(carry);
    }
}

/// The quotient and remainder of `a / d`, for `d != 0`.
pub(super) fn div_rem_small(a: &[u64], d: u64) -> (Vec<u64>, u64) {
    let mut quotient = zeros(a.len());
    let mut rem: u64 = 0;
    let divisor = u128::from(d);
    for (q, &limb) in quotient.iter_mut().rev().zip(a.iter().rev()) {
        let num = (u128::from(rem) << 64) | u128::from(limb);
        let (low, _) = split(num.checked_div(divisor).unwrap_or(0));
        let (r, _) = split(num.checked_rem(divisor).unwrap_or(0));
        *q = low;
        rem = r;
    }
    normalize(&mut quotient);
    (quotient, rem)
}

/// `a` shifted left by `bits` (below 64), with one more limb at the top,
/// zero or not.
fn shl_limbs(a: &[u64], bits: u32) -> Vec<u64> {
    let mut out = with_capacity(a.len().saturating_add(1));
    let mut carry = 0;
    for &limb in a {
        out.push(limb.wrapping_shl(bits) | carry);
        carry = if bits == 0 {
            0
        } else {
            limb.wrapping_shr(64_u32.wrapping_sub(bits))
        };
    }
    out.push(carry);
    out
}

/// `a` shifted right by `bits` (below 64), normalized.
fn shr_limbs(a: &[u64], bits: u32) -> Vec<u64> {
    let mut out = with_capacity(a.len());
    for (i, &limb) in a.iter().enumerate() {
        let next = a.get(i.wrapping_add(1)).copied().unwrap_or(0);
        let high = if bits == 0 {
            0
        } else {
            next.wrapping_shl(64_u32.wrapping_sub(bits))
        };
        out.push(limb.wrapping_shr(bits) | high);
    }
    normalize(&mut out);
    out
}

/// The quotient and remainder of `a / b`, for `b` not zero.
pub(super) fn div_rem(a: &[u64], b: &[u64]) -> (Vec<u64>, Vec<u64>) {
    div_rem_from(a, b, BURNIKEL_ZIEGLER)
}

/// [`div_rem`] with Burnikel and Ziegler's method from `threshold` limbs
/// (at least 2) of the divisor and of the quotient, which the tests lower
/// to reach its recursion with small operands.
pub(super) fn div_rem_from(a: &[u64], b: &[u64], threshold: usize) -> (Vec<u64>, Vec<u64>) {
    let a = trim(a);
    let b = trim(b);
    if cmp(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    let threshold = threshold.max(2);
    match b {
        [] => (Vec::new(), Vec::new()),
        [divisor] => {
            let (quotient, rest) = div_rem_small(a, *divisor);
            (quotient, from_u64(rest))
        }
        _ if b.len() >= threshold && a.len().saturating_sub(b.len()) >= threshold => {
            burnikel_ziegler(a, b, threshold)
        }
        _ => knuth(a, b),
    }
}

/// `a` times `β^k`, where β is 2⁶⁴: `k` zero limbs below `a`.
fn shifted(a: &[u64], k: usize) -> Vec<u64> {
    let a = trim(a);
    if a.is_empty() {
        return Vec::new();
    }
    let mut out = zeros(k);
    if out.try_reserve_exact(a.len()).is_err() {
        alloc::out_of_memory(u64::try_from(a.len()).unwrap_or(u64::MAX).saturating_mul(8));
    }
    out.extend_from_slice(a);
    out
}

/// `a mod β^k`.
fn low(a: &[u64], k: usize) -> &[u64] {
    trim(a.get(..k.min(a.len())).unwrap_or_default())
}

/// `a div β^k`.
fn high(a: &[u64], k: usize) -> &[u64] {
    trim(a.get(k..).unwrap_or_default())
}

/// Burnikel and Ziegler's division (MPI-I-98-1-022, as Brent and
/// Zimmermann's `RecursiveDivRem` states it), for `a >= b` and `b` of at
/// least two limbs, both normalized. The divisor is shifted so its top bit
/// is set, and the dividend is divided in blocks of the divisor's length
/// from the top, so that each step divides at most twice the divisor's
/// length by it.
#[expect(
    clippy::many_single_char_names,
    reason = "the names of the method's statement: `a = q b + r`, with `n` limbs in `b`"
)]
fn burnikel_ziegler(a: &[u64], b: &[u64], threshold: usize) -> (Vec<u64>, Vec<u64>) {
    let shift = b.last().map_or(0, |top| top.leading_zeros());
    let mut divisor = shl_limbs(b, shift);
    normalize(&mut divisor);
    let mut dividend = shl_limbs(a, shift);
    normalize(&mut dividend);
    let n = divisor.len();
    let mut quotient = zeros(dividend.len());
    let mut rest: Vec<u64> = Vec::new();
    let blocks = dividend.len().div_ceil(n);
    for block in (0..blocks).rev() {
        let start = block.saturating_mul(n);
        let end = start.saturating_add(n).min(dividend.len());
        let digits = dividend.get(start..end).unwrap_or_default();
        let current = add(&shifted(&rest, digits.len()), trim(digits));
        let (q, r) = recursive_div_rem(&current, &divisor, threshold);
        if let Some(dst) = quotient.get_mut(start..) {
            add_into(dst, &q);
        }
        rest = r;
    }
    normalize(&mut quotient);
    (quotient, shr_limbs(&rest, shift))
}

/// The quotient and remainder of `a / b` for `b` with its top bit set
/// and `a` of at most twice `b`'s length. Above `threshold` limbs of the
/// quotient, with `k` half of them and `b = b1 β^k + b0`, the top of `a`
/// is divided by `b1` twice, and each estimated quotient, which is never
/// below the true one, is lowered while the remainder it leaves is
/// negative. The steps keep `a = q b + r` with `0 <= r < b` whatever the
/// sizes, so the lengths decide only the speed.
#[expect(
    clippy::many_single_char_names,
    reason = "the names of `RecursiveDivRem`: `a = q b + r`, `n` and `m` the lengths of `b` \
              and the quotient, `k` the split, `x` and `y` the two sides of a remainder"
)]
fn recursive_div_rem(a: &[u64], b: &[u64], threshold: usize) -> (Vec<u64>, Vec<u64>) {
    let a = trim(a);
    let n = b.len();
    let m = a.len().saturating_sub(n);
    if m < threshold || n < threshold || cmp(a, b) == Ordering::Less {
        return match b {
            [divisor] => {
                let (quotient, rest) = div_rem_small(a, *divisor);
                (quotient, from_u64(rest))
            }
            _ if cmp(a, b) == Ordering::Less => (Vec::new(), a.to_vec()),
            _ => knuth(a, b),
        };
    }
    let k = m / 2;
    let (b0, b1) = b.split_at(k);
    let b0 = trim(b0);
    let one = [1];
    // The top: a div β^(2k) by b1, then the rest of a at β^k.
    let (mut q1, r1) = recursive_div_rem(high(a, k.saturating_mul(2)), b1, threshold);
    let mut x = add(
        &shifted(&r1, k.saturating_mul(2)),
        low(a, k.saturating_mul(2)),
    );
    let y = shifted(&mul(&q1, b0), k);
    let scaled = shifted(b, k);
    while cmp(&x, &y) == Ordering::Less {
        q1 = sub(&q1, &one);
        x = add(&x, &scaled);
    }
    let middle = sub(&x, &y);
    // The bottom: that remainder div β^k by b1, then its last k limbs.
    let (mut q0, r0) = recursive_div_rem(high(&middle, k), b1, threshold);
    let mut x = add(&shifted(&r0, k), low(&middle, k));
    let y = mul(&q0, b0);
    while cmp(&x, &y) == Ordering::Less {
        q0 = sub(&q0, &one);
        x = add(&x, b);
    }
    (add(&shifted(&q1, k), &q0), sub(&x, &y))
}

/// Knuth's algorithm D, for `a >= b` and `b` of at least two limbs, both
/// normalized. The divisor is shifted so its top bit is set, which keeps
/// each estimated quotient limb at most two above the true one.
#[expect(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "algorithm D indexes limbs within the bounds its loops set: \
              `j + n <= u.len() - 1` and `n >= 2`"
)]
fn knuth(a: &[u64], b: &[u64]) -> (Vec<u64>, Vec<u64>) {
    const BASE: u128 = 1 << 64;
    let shift = b.last().map_or(0, |top| top.leading_zeros());
    let divisor = shl_limbs(b, shift);
    let n = b.len();
    let top = u128::from(divisor[n - 1]);
    let next = u128::from(divisor[n - 2]);
    let mut work = shl_limbs(a, shift);
    let steps = a.len() - n + 1;
    let mut quotient = zeros(steps);
    for j in (0..steps).rev() {
        let num = (u128::from(work[j + n]) << 64) | u128::from(work[j + n - 1]);
        let mut guess = num / top;
        let mut rest = num % top;
        while guess >= BASE || guess * next > ((rest << 64) | u128::from(work[j + n - 2])) {
            guess -= 1;
            rest += top;
            if rest >= BASE {
                break;
            }
        }
        // Multiply and subtract.
        let (digit, _) = split(guess);
        let mut borrow = 0;
        let mut carry = 0;
        for i in 0..n {
            let (low, high) = mac(digit, divisor[i], 0, carry);
            carry = high;
            let (diff, next_borrow) = sbb(work[i + j], low, borrow);
            work[i + j] = diff;
            borrow = next_borrow;
        }
        let (diff, under) = sbb(work[j + n], carry, borrow);
        work[j + n] = diff;
        let mut digit = digit;
        if under != 0 {
            // The guess was one too large: add the divisor back.
            digit -= 1;
            let mut carry = 0;
            for i in 0..n {
                let (sum, next_carry) = adc(work[i + j], divisor[i], carry);
                work[i + j] = sum;
                carry = next_carry;
            }
            work[j + n] = work[j + n].wrapping_add(carry);
        }
        quotient[j] = digit;
    }
    normalize(&mut quotient);
    let remainder = shr_limbs(&work[..n], shift);
    (quotient, remainder)
}

/// The greatest common divisor, by Euclid's algorithm; `gcd(0, 0)` is 0.
pub(super) fn gcd(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut larger = trim(a).to_vec();
    let mut smaller = trim(b).to_vec();
    while !smaller.is_empty() {
        if let ([high], [low]) = (larger.as_slice(), smaller.as_slice()) {
            // One limb each: finish in 64-bit arithmetic.
            let (mut high, mut low) = (*high, *low);
            while low != 0 {
                (high, low) = (low, high.checked_rem(low).unwrap_or(0));
            }
            return from_u64(high);
        }
        let (_, rest) = div_rem(&larger, &smaller);
        larger = smaller;
        smaller = rest;
    }
    larger
}

/// `base` to the power `exponent`, by squaring. A result that could not
/// be allocated is `out of memory` before any work.
pub(super) fn pow(base: &[u64], exponent: u64) -> Vec<u64> {
    let base = trim(base);
    if exponent == 0 || base == [1] {
        return vec![1];
    }
    if base.is_empty() {
        return Vec::new();
    }
    let bits = bit_length(base).saturating_mul(exponent);
    if bits > u64::try_from(isize::MAX).unwrap_or(u64::MAX) / 8 {
        alloc::out_of_memory(bits / 8);
    }
    let mut result = vec![1];
    let mut square = base.to_vec();
    let mut left = exponent;
    loop {
        if left & 1 == 1 {
            result = mul(&result, &square);
        }
        left >>= 1;
        if left == 0 {
            return result;
        }
        square = mul(&square, &square);
    }
}

/// The largest power of `base` that fits a limb, and its exponent.
fn chunk(base: u64) -> (u64, usize) {
    let mut power = base;
    let mut digits: usize = 1;
    while let Some(next) = power.checked_mul(base) {
        power = next;
        digits = digits.saturating_add(1);
    }
    (power, digits)
}

/// The digits of `a` in `base` (2 to 36), lowercase, most significant
/// first, and `0` for zero.
pub(super) fn to_text(a: &[u64], base: u64) -> Vec<u8> {
    to_text_from(a, base, TEXT)
}

/// [`to_text`] by divide and conquer from `threshold` limbs (at least 2),
/// which the tests lower to reach the recursion with small values.
pub(super) fn to_text_from(a: &[u64], base: u64, threshold: usize) -> Vec<u8> {
    let a = trim(a);
    let threshold = threshold.max(2);
    let (power, width) = chunk(base);
    let mut out = Vec::new();
    if a.len() < threshold {
        chunk_text(a, base, None, &mut out);
        return out;
    }
    // The next level has about twice the last one's limbs, and the largest
    // that splits `a` has at most half of its limbs.
    let powers = Powers::up_to(power, width, |last, _| {
        last.len().saturating_mul(4) <= a.len().saturating_add(1)
    });
    // A digit holds at least `ilog2(base)` bits.
    let digits = u64::try_from(a.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(64)
        .checked_div(u64::from(base.checked_ilog2().unwrap_or(1)))
        .unwrap_or(0);
    if out
        .try_reserve(usize::try_from(digits).unwrap_or(usize::MAX))
        .is_err()
    {
        alloc::out_of_memory(digits);
    }
    split_text(a, base, &powers, None, threshold, &mut out);
    out
}

/// The squares of a base's chunk: level `i` is `power^(2^i)`, which has
/// `width * 2^i` digits in the base.
struct Powers {
    /// Each level's value and its number of digits.
    levels: Vec<(Vec<u64>, usize)>,
}

impl Powers {
    /// The levels from `power`, which has `width` digits, while `wanted`
    /// accepts the last level's value and the next one's number of digits.
    fn up_to(power: u64, width: usize, wanted: impl Fn(&[u64], usize) -> bool) -> Self {
        let mut levels = vec![(from_u64(power), width)];
        while let Some((last, digits)) = levels.last() {
            let digits = digits.saturating_mul(2);
            if !wanted(last, digits) {
                break;
            }
            let next = mul(last, last);
            levels.push((next, digits));
        }
        Self { levels }
    }
}

/// Appends the digits of `a`, padded with zeros to `pad` digits when it
/// is given: below `threshold` limbs by chunks, else as the digits of
/// `a div p` and then the digits of `a mod p` padded to `p`'s, for the
/// largest level `p` of `powers` of at most half `a`'s length.
fn split_text(
    a: &[u64],
    base: u64,
    powers: &Powers,
    pad: Option<usize>,
    threshold: usize,
    out: &mut Vec<u8>,
) {
    let a = trim(a);
    let level = powers
        .levels
        .iter()
        .rev()
        .find(|(value, _)| value.len().saturating_mul(2) <= a.len().saturating_add(1));
    let Some((divisor, low_digits)) = level.filter(|_| a.len() >= threshold) else {
        chunk_text(a, base, pad, out);
        return;
    };
    let (q, r) = div_rem(a, divisor);
    split_text(
        &q,
        base,
        powers,
        pad.map(|pad| pad.saturating_sub(*low_digits)),
        threshold,
        out,
    );
    split_text(&r, base, powers, Some(*low_digits), threshold, out);
}

/// Appends the digits of `a` chunk by chunk, which is quadratic in its
/// length, padded with zeros to `pad` digits when it is given, else `0`
/// for zero.
fn chunk_text(a: &[u64], base: u64, pad: Option<usize>, out: &mut Vec<u8>) {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let (power, width) = chunk(base);
    let mut pieces = Vec::new();
    let mut rest = trim(a).to_vec();
    while !rest.is_empty() {
        let (q, r) = div_rem_small(&rest, power);
        pieces.push(r);
        rest = q;
    }
    let start = out.len();
    // A chunk's digits, from the least significant, padded with zeros to
    // `width` below the top chunk.
    let mut push_piece = |piece: u64, pad: bool| {
        let mut buffer = [b'0'; 64];
        let mut at = buffer.len();
        let mut rest = piece;
        loop {
            at = at.saturating_sub(1);
            let digit = usize::try_from(rest.checked_rem(base).unwrap_or(0)).unwrap_or(0);
            if let (Some(slot), Some(&d)) = (buffer.get_mut(at), DIGITS.get(digit)) {
                *slot = d;
            }
            rest = rest.checked_div(base).unwrap_or(0);
            let written = buffer.len().saturating_sub(at);
            if (rest == 0 && (!pad || written >= width)) || at == 0 {
                break;
            }
        }
        out.extend_from_slice(buffer.get(at..).unwrap_or_default());
    };
    if let Some((&top, lower)) = pieces.split_last() {
        push_piece(top, false);
        for &piece in lower.iter().rev() {
            push_piece(piece, true);
        }
    }
    let written = out.len().saturating_sub(start);
    match pad {
        Some(pad) if written < pad => {
            let zeros = pad.saturating_sub(written);
            out.splice(start..start, std::iter::repeat_n(b'0', zeros));
        }
        None if written == 0 => out.push(b'0'),
        Some(_) | None => {}
    }
}

/// The value of one ASCII digit in `base`, if it is one.
fn digit_value(byte: u8, base: u64) -> Option<u64> {
    let value = match byte {
        b'0'..=b'9' => byte.wrapping_sub(b'0'),
        b'a'..=b'z' => byte.wrapping_sub(b'a').wrapping_add(10),
        b'A'..=b'Z' => byte.wrapping_sub(b'A').wrapping_add(10),
        _ => return None,
    };
    let value = u64::from(value);
    (value < base).then_some(value)
}

/// The magnitude written by `digits` in `base` (2 to 36), or `None` when
/// it is empty or holds anything but digits of the base.
pub(super) fn parse(digits: &[u8], base: u64) -> Option<Vec<u64>> {
    parse_from(digits, base, PARSE)
}

/// [`parse`] by divide and conquer from about `threshold` limbs (at least
/// 2), which the tests lower to reach the recursion with short texts.
pub(super) fn parse_from(digits: &[u8], base: u64, threshold: usize) -> Option<Vec<u64>> {
    if digits.is_empty() {
        return None;
    }
    let (power, width) = chunk(base);
    let limit = threshold.max(2).saturating_mul(width);
    if digits.len() <= limit {
        return chunk_parse(digits, base);
    }
    // Levels of fewer digits than the text, the largest of which splits it.
    let powers = Powers::up_to(power, width, |_, count| count < digits.len());
    split_parse(digits, base, &powers, limit)
}

/// The magnitude of `digits`: below `limit` digits by chunks, else the
/// high part times the largest level of `powers` with fewer digits than
/// `digits`, plus the low part of that level's digits.
fn split_parse(digits: &[u8], base: u64, powers: &Powers, limit: usize) -> Option<Vec<u64>> {
    let level = powers
        .levels
        .iter()
        .rev()
        .find(|(_, count)| *count < digits.len());
    let Some((scale, count)) = level.filter(|_| digits.len() > limit) else {
        return chunk_parse(digits, base);
    };
    let (top, bottom) = digits.split_at(digits.len().saturating_sub(*count));
    let high = split_parse(top, base, powers, limit)?;
    let low = split_parse(bottom, base, powers, limit)?;
    let mut out = mul(&high, scale);
    out = add(&out, &low);
    normalize(&mut out);
    Some(out)
}

/// The magnitude of `digits` chunk by chunk, which is quadratic in their
/// number, or `None` for a character that is not a digit of `base`.
fn chunk_parse(digits: &[u8], base: u64) -> Option<Vec<u64>> {
    let (_, width) = chunk(base);
    let mut out = Vec::new();
    for piece in digits.chunks(width) {
        let mut value: u64 = 0;
        let mut scale: u64 = 1;
        for &byte in piece {
            value = value
                .wrapping_mul(base)
                .wrapping_add(digit_value(byte, base)?);
            scale = scale.wrapping_mul(base);
        }
        mul_small_add(&mut out, scale, value);
    }
    normalize(&mut out);
    Some(out)
}

/// The nearest `f64` to `a`, ties to even, and infinity beyond the largest
/// finite one.
pub(super) fn to_f64(a: &[u64]) -> f64 {
    const FRACTION: u64 = (1 << 52) - 1;
    let a = trim(a);
    let bits = bit_length(a);
    if bits == 0 {
        return 0.0;
    }
    if bits <= 53 {
        // Exact: `v = m * 2^(bits - 53)` with `m` shifted up to 53 bits.
        let v = a.first().copied().unwrap_or(0);
        let up = u32::try_from(53_u64.saturating_sub(bits)).unwrap_or(0);
        let biased = bits.saturating_add(1022);
        return f64::from_bits(biased.wrapping_shl(52) | (v.wrapping_shl(up) & FRACTION));
    }
    if bits > 1024 {
        return f64::INFINITY;
    }
    // The top 53 bits, the bit below them and whether any bit under that is
    // set, rounded to nearest, ties to even.
    let mut shift = bits.saturating_sub(53);
    let mut mantissa = top_bits(a, shift) & ((1 << 53) - 1);
    let round = bit_is_set(a, shift.saturating_sub(1));
    let sticky = below_is_set(a, shift.saturating_sub(1));
    if round && (sticky || mantissa & 1 == 1) {
        mantissa = mantissa.wrapping_add(1);
        if mantissa == 1 << 53 {
            mantissa >>= 1;
            shift = shift.saturating_add(1);
        }
    }
    // `mantissa * 2^shift`, with `mantissa`'s top bit at 52.
    let biased = shift.saturating_add(1075);
    if biased >= 2047 {
        return f64::INFINITY;
    }
    f64::from_bits(biased.wrapping_shl(52) | (mantissa & FRACTION))
}

/// Whether bit `at` of `a` is set.
fn bit_is_set(a: &[u64], at: u64) -> bool {
    let limb = usize::try_from(at / 64).unwrap_or(usize::MAX);
    let offset = u32::try_from(at % 64).unwrap_or(0);
    a.get(limb)
        .is_some_and(|&limb| limb.wrapping_shr(offset) & 1 == 1)
}

/// The bits of `a` from bit `from` up, as one limb (the low 64 of them).
fn top_bits(a: &[u64], from: u64) -> u64 {
    let limb = usize::try_from(from / 64).unwrap_or(usize::MAX);
    let offset = u32::try_from(from % 64).unwrap_or(0);
    let low = a.get(limb).copied().unwrap_or(0).wrapping_shr(offset);
    let high = if offset == 0 {
        0
    } else {
        a.get(limb.saturating_add(1))
            .copied()
            .unwrap_or(0)
            .wrapping_shl(64_u32.wrapping_sub(offset))
    };
    low | high
}

/// Whether any bit of `a` below bit `below` is set.
fn below_is_set(a: &[u64], below: u64) -> bool {
    let whole = usize::try_from(below / 64).unwrap_or(usize::MAX);
    let offset = u32::try_from(below % 64).unwrap_or(0);
    a.iter().take(whole).any(|&limb| limb != 0)
        || (offset != 0
            && a.get(whole)
                .is_some_and(|&limb| limb & 1_u64.wrapping_shl(offset).wrapping_sub(1) != 0))
}
