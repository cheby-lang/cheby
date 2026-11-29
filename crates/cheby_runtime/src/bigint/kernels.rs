//! The C entry points of `std::bigint` (D-2103, D-2111): one per
//! `@external(native, "cheby_bigint_…")` of `std/bigint.cheby`. Arguments are
//! borrowed and results owned (D-187, D-455).
//!
//! An operand comes as an `Int` and a `Bytes`: the `Bytes` is empty for a
//! `Small`, whose value is the `Int`, and otherwise holds a `Big`'s sign byte
//! and little-endian limbs (D-2104). A `BigInt` result is a
//! `Result<Int, Bytes>`: `Ok` for a value within ±(2⁵³−1), which the Cheby
//! side makes a `Small`, and `Err` with the canonical bytes otherwise.

use std::cmp::Ordering;

use super::limbs;
use crate::abi::Word;
use crate::unwind::guard::{DropOnUnwind, guarded};
use crate::{list, values};

/// The largest magnitude of a `Small`, 2⁵³−1, on every target (D-2104).
pub(super) const SAFE: u64 = (1 << 53) - 1;

/// A signed integer: its magnitude and sign. Zero is never negative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Value {
    pub(super) negative: bool,
    pub(super) magnitude: Vec<u64>,
}

impl Value {
    /// The value of `magnitude` with a sign, normalized.
    pub(super) fn new(negative: bool, mut magnitude: Vec<u64>) -> Self {
        limbs::normalize(&mut magnitude);
        Self {
            negative: negative && !magnitude.is_empty(),
            magnitude,
        }
    }

    pub(super) fn from_i64(n: i64) -> Self {
        Self::new(n < 0, limbs::from_u64(n.unsigned_abs()))
    }

    pub(super) fn from_u64(n: u64) -> Self {
        Self::new(false, limbs::from_u64(n))
    }

    fn is_zero(&self) -> bool {
        self.magnitude.is_empty()
    }

    fn negated(self) -> Self {
        Self::new(!self.negative, self.magnitude)
    }

    /// The value as an `i64` when its magnitude is at most `limit`, or
    /// `2^63` for a negative value when `limit` is `2^63`.
    fn within(&self, limit: u64) -> Option<i64> {
        match self.magnitude.as_slice() {
            [] => Some(0),
            [m] if *m <= limit => {
                if self.negative {
                    0_i64.checked_sub_unsigned(*m)
                } else {
                    i64::try_from(*m).ok()
                }
            }
            _ => None,
        }
    }

    /// The value when it is a `Small` (D-2104).
    pub(super) fn small(&self) -> Option<i64> {
        self.within(SAFE)
    }

    /// The value when it fits an `i64`.
    pub(super) fn to_i64(&self) -> Option<i64> {
        self.within(1 << 63)
    }

    /// The value when it fits a `u64`.
    pub(super) fn to_u64(&self) -> Option<u64> {
        match (self.negative, self.magnitude.as_slice()) {
            (_, []) => Some(0),
            (false, [m]) => Some(*m),
            _ => None,
        }
    }

    /// The canonical bytes of a `Big` (D-2104).
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.magnitude.len().saturating_mul(8).saturating_add(1));
        out.push(u8::from(self.negative));
        for limb in &self.magnitude {
            out.extend_from_slice(&limb.to_le_bytes());
        }
        out
    }

    /// The value of a `Big`'s bytes.
    pub(super) fn decode(data: &[u8]) -> Self {
        let (negative, rest) = data
            .split_first()
            .map_or((false, &[][..]), |(&sign, rest)| (sign == 1, rest));
        let mut magnitude = limbs::with_capacity(rest.len() / 8);
        magnitude.extend(
            rest.as_chunks::<8>()
                .0
                .iter()
                .map(|&limb| u64::from_le_bytes(limb)),
        );
        Self::new(negative, magnitude)
    }
}

/// `a + b`.
pub(super) fn sum(a: &Value, b: &Value) -> Value {
    if a.negative == b.negative {
        return Value::new(a.negative, limbs::add(&a.magnitude, &b.magnitude));
    }
    match limbs::cmp(&a.magnitude, &b.magnitude) {
        Ordering::Less => Value::new(b.negative, limbs::sub(&b.magnitude, &a.magnitude)),
        Ordering::Equal | Ordering::Greater => {
            Value::new(a.negative, limbs::sub(&a.magnitude, &b.magnitude))
        }
    }
}

/// `a * b`.
pub(super) fn product(a: &Value, b: &Value) -> Value {
    Value::new(
        a.negative != b.negative,
        limbs::mul(&a.magnitude, &b.magnitude),
    )
}

/// Orders two values.
pub(super) fn order(a: &Value, b: &Value) -> Ordering {
    match (a.negative, b.negative) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (false, false) => limbs::cmp(&a.magnitude, &b.magnitude),
        (true, true) => limbs::cmp(&b.magnitude, &a.magnitude),
    }
}

/// Which result of a division `divide` returns: the `mode` argument of
/// `cheby_bigint_divide`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Division {
    /// `div`: the quotient rounded toward zero (D-069).
    Div,
    /// `rem`: its remainder, with the sign of the dividend (D-092).
    Rem,
    /// `floor_div`: the quotient rounded toward negative infinity (D-1056).
    FloorDiv,
    /// `modulo`: its remainder, with the sign of the divisor (D-1056).
    Modulo,
}

impl Division {
    /// The mode of its number, 0 to 3 in the order above.
    fn of(mode: i64) -> Option<Self> {
        match mode {
            0 => Some(Self::Div),
            1 => Some(Self::Rem),
            2 => Some(Self::FloorDiv),
            3 => Some(Self::Modulo),
            _ => None,
        }
    }
}

/// One result of `a / b`, for `b` not zero; zero when it is.
pub(super) fn divide(a: &Value, b: &Value, mode: Division) -> Value {
    let (q, r) = limbs::div_rem(&a.magnitude, &b.magnitude);
    let mut quotient = Value::new(a.negative != b.negative, q);
    let mut remainder = Value::new(a.negative, r);
    let floored = matches!(mode, Division::FloorDiv | Division::Modulo);
    if floored && !remainder.is_zero() && remainder.negative != b.negative {
        quotient = sum(&quotient, &Value::from_i64(-1));
        remainder = sum(&remainder, b);
    }
    match mode {
        Division::Div | Division::FloorDiv => quotient,
        Division::Rem | Division::Modulo => remainder,
    }
}

/// The greatest common divisor, never negative (D-1606).
pub(super) fn gcd(a: &Value, b: &Value) -> Value {
    Value::new(false, limbs::gcd(&a.magnitude, &b.magnitude))
}

/// The text of `n` in `base`, with a `-` when negative.
pub(super) fn text(n: &Value, base: u64) -> String {
    let digits = limbs::to_text(&n.magnitude, base);
    let mut out = String::with_capacity(digits.len().saturating_add(1));
    if n.negative {
        out.push('-');
    }
    out.extend(digits.iter().map(|&d| char::from(d)));
    out
}

/// The value of an optional `-` and digits of `base` (D-312, D-390).
pub(super) fn parse(text: &[u8], base: u64) -> Option<Value> {
    if !(2..=36).contains(&base) {
        return None;
    }
    let (negative, digits) = match text.split_first() {
        Some((b'-', rest)) => (true, rest),
        _ => (false, text),
    };
    limbs::parse(digits, base).map(|magnitude| Value::new(negative, magnitude))
}

/// Every integer written in `text`, by `int::find_all`'s rules (D-1605,
/// D-2109): runs of ASCII digits, negative after a `-` that does not follow a
/// digit. Each byte of a character outside ASCII is a separator, as the
/// character is.
pub(super) fn find_all(text: &[u8]) -> Vec<Value> {
    let mut found = Vec::new();
    let mut i = 0;
    let mut after_digit = false;
    while let Some(&byte) = text.get(i) {
        let next_is_digit = text
            .get(i.saturating_add(1))
            .is_some_and(u8::is_ascii_digit);
        let (negative, start) = if byte == b'-' && !after_digit && next_is_digit {
            (true, i.saturating_add(1))
        } else if byte.is_ascii_digit() {
            (false, i)
        } else {
            after_digit = false;
            i = i.saturating_add(1);
            continue;
        };
        let rest = text.get(start..).unwrap_or_default();
        let len = rest
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(rest.len());
        let digits = rest.get(..len).unwrap_or_default();
        let magnitude = limbs::parse(digits, 10).unwrap_or_default();
        found.push(Value::new(negative, magnitude));
        i = start.saturating_add(len);
        after_digit = true;
    }
    found
}

/// The decimal digits of the magnitude, most significant first, and `[0]`
/// for zero (D-1654).
pub(super) fn to_digits(n: &Value) -> Vec<i64> {
    limbs::to_text(&n.magnitude, 10)
        .iter()
        .map(|&d| i64::from(d.wrapping_sub(b'0')))
        .collect()
}

/// Reads an operand: `small` when `big` is empty, else `big`'s value.
///
/// # Safety
///
/// `big` is a live `Bytes`, borrowed for the call.
unsafe fn operand(small: i64, big: Word) -> Value {
    // SAFETY: forwarded from the caller.
    let data = unsafe { values::bytes_of(big) };
    if data.is_empty() {
        Value::from_i64(small)
    } else {
        Value::decode(data)
    }
}

/// `Ok(word)` or `Err(word)`, releasing `word` if the wrapper cannot be
/// allocated.
fn wrap(word: Word, ok: bool) -> Word {
    let held = DropOnUnwind::new([word]);
    let [word] = held.words();
    let out = if ok {
        values::ok(word)
    } else {
        values::err(word)
    };
    held.disarm();
    out
}

/// The `Result<Int, Bytes>` of a `BigInt` result (D-2104, D-2111).
pub(super) fn finish(n: &Value) -> Word {
    match n.small() {
        Some(small) => wrap(values::int_word(small), true),
        None => wrap(values::bytes(&n.encode()), false),
    }
}

/// `Ok(word)` of a value that fits, or `Err(Nil)` (D-309).
fn fits(word: Option<Word>) -> Word {
    word.map_or_else(values::err_nil, |word| wrap(word, true))
}

// ---------------------------------------------------------------------
// Arithmetic

/// `bigint::add`'s kernel: `a + b`.
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_add(a: i64, a_big: Word, b: i64, b_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        finish(&sum(&a, &b))
    })
}

/// `bigint::sub`'s kernel: `a - b`.
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_sub(a: i64, a_big: Word, b: i64, b_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        finish(&sum(&a, &b.negated()))
    })
}

/// `bigint::mul`'s kernel: `a * b`.
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_mul(a: i64, a_big: Word, b: i64, b_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        finish(&product(&a, &b))
    })
}

/// The kernel of the four divisions: `mode` 0 is `div`, 1 `rem`, 2
/// `floor_div` and 3 `modulo`. The Cheby side never passes a zero
/// divisor; the result is zero then.
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_divide(
    a: i64,
    a_big: Word,
    b: i64,
    b_big: Word,
    mode: i64,
) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        let mode = Division::of(mode).unwrap_or(Division::Div);
        finish(&divide(&a, &b, mode))
    })
}

/// `bigint::compare`'s kernel.
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_compare(
    a: i64,
    a_big: Word,
    b: i64,
    b_big: Word,
) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        values::order(order(&a, &b))
    })
}

/// `-n` of a `Big`'s bytes, which is a `Big` too.
///
/// # Safety
///
/// `big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_negate(big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(0, big) };
        values::bytes(&n.negated().encode())
    })
}

/// The absolute value of a `Big`'s bytes, which is a `Big` too.
///
/// # Safety
///
/// `big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_abs(big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(0, big) };
        values::bytes(&Value::new(false, n.magnitude).encode())
    })
}

/// `bigint::pow`'s kernel, with `exponent` already clamped to zero or more
/// (D-298).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_pow(n: i64, n_big: Word, exponent: i64) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        let exponent = u64::try_from(exponent).unwrap_or(0);
        let negative = n.negative && exponent & 1 == 1;
        finish(&Value::new(negative, limbs::pow(&n.magnitude, exponent)))
    })
}

/// `bigint::gcd`'s kernel (D-1606).
///
/// # Safety
///
/// `a_big` and `b_big` are live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_gcd(a: i64, a_big: Word, b: i64, b_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (a, b) = unsafe { (operand(a, a_big), operand(b, b_big)) };
        finish(&gcd(&a, &b))
    })
}

// ---------------------------------------------------------------------
// Text

/// `bigint::show`'s kernel: decimal digits (D-2109).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_show(n: i64, n_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        values::string(&text(&n, 10))
    })
}

/// `bigint::to_base`'s kernel: `Err(Nil)` outside bases 2 to 36 (D-390).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_base(n: i64, n_big: Word, base: i64) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        let base = u64::try_from(base)
            .ok()
            .filter(|base| (2..=36).contains(base));
        fits(base.map(|base| values::string(&text(&n, base))))
    })
}

/// `bigint::parse_base`'s kernel: `Ok` of the `Result<Int, Bytes>` of the
/// value, or `Err(Nil)`.
///
/// # Safety
///
/// `text` is a live `String`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_parse_base(text: Word, base: i64) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let text = unsafe { values::bytes_of(text) };
        let value = u64::try_from(base).ok().and_then(|base| parse(text, base));
        fits(value.map(|value| finish(&value)))
    })
}

/// `bigint::find_all`'s kernel: the `Result<Int, Bytes>` of each integer,
/// in order (D-2109).
///
/// # Safety
///
/// `text` is a live `String`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_find_all(text: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let text = unsafe { values::bytes_of(text) };
        list::from_iter(find_all(text).iter().map(finish))
    })
}

/// `bigint::to_digits`'s kernel (D-1654).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_digits(n: i64, n_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        list::from_iter(to_digits(&n).into_iter().map(values::int_word))
    })
}

// ---------------------------------------------------------------------
// Conversions

/// `bigint::from_int`'s kernel, for an `Int` beyond ±(2⁵³−1) (D-2106).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn cheby_bigint_from_int(n: i64) -> Word {
    guarded(None, || finish(&Value::from_i64(n)))
}

/// `bigint::from_i64`'s kernel (D-2106).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn cheby_bigint_from_i64(n: i64) -> Word {
    guarded(None, || finish(&Value::from_i64(n)))
}

/// `bigint::from_u64`'s kernel (D-2106).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn cheby_bigint_from_u64(n: u64) -> Word {
    guarded(None, || finish(&Value::from_u64(n)))
}

/// The kernels of `bigint::from_i8` to `from_u32`: the value as an `Int`, which
/// is always a `Small` (D-2106).
macro_rules! widen {
    ($($name:ident: $t:ty),* $(,)?) => {
        $(
            #[doc = concat!("The widening of `", stringify!($t), "` to a `Small` (D-2106).")]
            #[unsafe(no_mangle)]
            pub(crate) extern "C" fn $name(n: $t) -> i64 {
                i64::from(n)
            }
        )*
    };
}

widen! {
    cheby_bigint_from_i8: i8,
    cheby_bigint_from_i16: i16,
    cheby_bigint_from_i32: i32,
    cheby_bigint_from_u8: u8,
    cheby_bigint_from_u16: u16,
    cheby_bigint_from_u32: u32,
}

/// `int::from_bigint`'s kernel: `Err(Nil)` beyond the native `Int`'s range
/// (D-2106).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_int(n: i64, n_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        fits(n.to_i64().map(values::int_word))
    })
}

/// `i64::from_bigint`'s kernel (D-2106).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_i64(n: i64, n_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        fits(n.to_i64().map(values::int_word))
    })
}

/// `u64::from_bigint`'s kernel (D-2106).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_u64(n: i64, n_big: Word) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        fits(n.to_u64().map(values::u64_word))
    })
}

/// `float::from_bigint`'s kernel: the nearest `Float`, ties to even, and an
/// infinity beyond the largest finite one (D-2106).
///
/// # Safety
///
/// `n_big` is a live `Bytes`, borrowed.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_bigint_to_float(n: i64, n_big: Word) -> f64 {
    // Decoding allocates a vector, whose failure is `out of memory`.
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let n = unsafe { operand(n, n_big) };
        let magnitude = limbs::to_f64(&n.magnitude);
        if n.negative { -magnitude } else { magnitude }
    })
}

/// One kernel: symbol, address, C parameter types and C result type.
pub(super) type Entry = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// Every `std::bigint` kernel.
#[expect(
    clippy::as_conversions,
    reason = "taking the address of a function needs an `as` cast"
)]
#[expect(clippy::too_many_lines, reason = "one table row per kernel")]
pub(super) fn all() -> Vec<Entry> {
    const W: &str = "Word";
    const I: &str = "i64";
    const PAIR: &[&str] = &[I, W, I, W];
    const ONE: &[&str] = &[I, W];
    vec![
        ("cheby_bigint_add", cheby_bigint_add as *const u8, PAIR, W),
        ("cheby_bigint_sub", cheby_bigint_sub as *const u8, PAIR, W),
        ("cheby_bigint_mul", cheby_bigint_mul as *const u8, PAIR, W),
        (
            "cheby_bigint_divide",
            cheby_bigint_divide as *const u8,
            &[I, W, I, W, I],
            W,
        ),
        (
            "cheby_bigint_compare",
            cheby_bigint_compare as *const u8,
            PAIR,
            W,
        ),
        (
            "cheby_bigint_negate",
            cheby_bigint_negate as *const u8,
            &[W],
            W,
        ),
        ("cheby_bigint_abs", cheby_bigint_abs as *const u8, &[W], W),
        (
            "cheby_bigint_pow",
            cheby_bigint_pow as *const u8,
            &[I, W, I],
            W,
        ),
        ("cheby_bigint_gcd", cheby_bigint_gcd as *const u8, PAIR, W),
        ("cheby_bigint_show", cheby_bigint_show as *const u8, ONE, W),
        (
            "cheby_bigint_to_base",
            cheby_bigint_to_base as *const u8,
            &[I, W, I],
            W,
        ),
        (
            "cheby_bigint_parse_base",
            cheby_bigint_parse_base as *const u8,
            &[W, I],
            W,
        ),
        (
            "cheby_bigint_find_all",
            cheby_bigint_find_all as *const u8,
            &[W],
            W,
        ),
        (
            "cheby_bigint_to_digits",
            cheby_bigint_to_digits as *const u8,
            ONE,
            W,
        ),
        (
            "cheby_bigint_from_int",
            cheby_bigint_from_int as *const u8,
            &[I],
            W,
        ),
        (
            "cheby_bigint_from_i8",
            cheby_bigint_from_i8 as *const u8,
            &["i8"],
            I,
        ),
        (
            "cheby_bigint_from_i16",
            cheby_bigint_from_i16 as *const u8,
            &["i16"],
            I,
        ),
        (
            "cheby_bigint_from_i32",
            cheby_bigint_from_i32 as *const u8,
            &["i32"],
            I,
        ),
        (
            "cheby_bigint_from_i64",
            cheby_bigint_from_i64 as *const u8,
            &[I],
            W,
        ),
        (
            "cheby_bigint_from_u8",
            cheby_bigint_from_u8 as *const u8,
            &["u8"],
            I,
        ),
        (
            "cheby_bigint_from_u16",
            cheby_bigint_from_u16 as *const u8,
            &["u16"],
            I,
        ),
        (
            "cheby_bigint_from_u32",
            cheby_bigint_from_u32 as *const u8,
            &["u32"],
            I,
        ),
        (
            "cheby_bigint_from_u64",
            cheby_bigint_from_u64 as *const u8,
            &["u64"],
            W,
        ),
        (
            "cheby_bigint_to_int",
            cheby_bigint_to_int as *const u8,
            ONE,
            W,
        ),
        (
            "cheby_bigint_to_i64",
            cheby_bigint_to_i64 as *const u8,
            ONE,
            W,
        ),
        (
            "cheby_bigint_to_u64",
            cheby_bigint_to_u64 as *const u8,
            ONE,
            W,
        ),
        (
            "cheby_bigint_to_float",
            cheby_bigint_to_float as *const u8,
            ONE,
            "f64",
        ),
    ]
}
