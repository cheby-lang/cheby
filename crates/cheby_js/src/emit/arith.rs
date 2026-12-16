//! Arithmetic (js-backend.md §4). An integer of at most 32 bits and an `Int`
//! are numbers, `I64` and `U64` are `BigInt`s.
//!
//! Most forms read an operand twice, so the operands that come here are names
//! and literals where [`checked_twice`] and [`compare_twice`] say so.

use cheby_iface::Ice;
use cheby_mir::{ArithOp, BitOp, CmpOp, Repr};

use crate::ast::{BinOp, Expr, UnOp};
use crate::emit::Unit;

/// The number `x`.
pub(super) fn float(x: f64) -> Expr {
    if x.is_nan() {
        return Expr::Num("NaN".into());
    }
    if x.is_infinite() {
        return Expr::Num(if x > 0.0 { "Infinity" } else { "-Infinity" }.into());
    }
    let text = format!("{x:?}");
    Expr::Num(text.strip_suffix(".0").unwrap_or(&text).into())
}

/// The sized number of `repr` with these bits.
pub(super) fn sized(repr: Repr, bits: u64) -> Result<Expr, Ice> {
    // A case of a switch has only the bits of its width.
    let unused = 64_u32.saturating_sub(repr.int_bits().unwrap_or(64));
    let signed = i64::from_ne_bytes(bits.to_ne_bytes())
        .wrapping_shl(unused)
        .wrapping_shr(unused);
    Ok(match repr {
        Repr::I8 | Repr::I16 | Repr::I32 => Expr::int(signed),
        Repr::U8 | Repr::U16 | Repr::U32 => Expr::int(i64::try_from(bits).unwrap_or(i64::MAX)),
        Repr::I64 => Expr::Num(format!("{signed}n").into()),
        Repr::U64 => Expr::Num(format!("{bits}n").into()),
        Repr::F32 => {
            let bits = u32::try_from(bits).map_err(|_| Ice::new("an F32 has 32 bits"))?;
            float(f64::from(f32::from_bits(bits)))
        }
        Repr::Value | Repr::Int | Repr::Float | Repr::Bool => {
            return Err(Ice::new(format!("a sized constant of {repr}")));
        }
    })
}

/// The value of a case of a switch on `repr`.
pub(super) fn case(repr: Repr, bits: u64) -> Result<Expr, Ice> {
    match repr {
        Repr::Int => Ok(Expr::int(i64::from_ne_bytes(bits.to_ne_bytes()))),
        Repr::Bool => Ok(Expr::Bool(bits != 0)),
        Repr::Value
        | Repr::Float
        | Repr::I8
        | Repr::I16
        | Repr::I32
        | Repr::I64
        | Repr::U8
        | Repr::U16
        | Repr::U32
        | Repr::U64
        | Repr::F32 => sized(repr, bits),
    }
}

/// The value of an integer literal that is a number.
fn literal(e: &Expr) -> Option<i64> {
    match e {
        Expr::Num(n) => n.parse().ok(),
        Expr::Undefined
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Str(_)
        | Expr::Var(_)
        | Expr::Temp
        | Expr::SetTemp(_)
        | Expr::Caught
        | Expr::Sym(_)
        | Expr::FnValue(_)
        | Expr::Member(..)
        | Expr::Index(..)
        | Expr::Un(..)
        | Expr::Bin(..)
        | Expr::Cond(_)
        | Expr::New(..)
        | Expr::Call(..)
        | Expr::Pure(..)
        | Expr::Object(_)
        | Expr::Array(_)
        | Expr::Site(_)
        | Expr::Func(_) => None,
    }
}

/// Whether `e` is a float literal that is not NaN.
fn is_float_literal(e: &Expr) -> bool {
    matches!(e, Expr::Num(n) if &**n != "NaN")
}

const fn is_big(repr: Repr) -> bool {
    matches!(repr, Repr::I64 | Repr::U64)
}

/// The least and the greatest integer of `repr`, at most 32 bits.
fn range(repr: Repr) -> Option<(i64, i64)> {
    Some(match repr {
        Repr::I8 => (-128, 127),
        Repr::I16 => (-32_768, 32_767),
        Repr::I32 => (-2_147_483_648, 2_147_483_647),
        Repr::U8 => (0, 255),
        Repr::U16 => (0, 65_535),
        Repr::U32 => (0, 4_294_967_295),
        Repr::Value | Repr::Int | Repr::Float | Repr::Bool | Repr::I64 | Repr::U64 | Repr::F32 => {
            return None;
        }
    })
}

/// `e | 0`
fn to_int32(e: Expr) -> Expr {
    Expr::bin(BinOp::BitOr, e, Expr::int(0))
}

/// Whether `e`, a name, is an integer of 32 bits.
fn is_int32(e: &Expr) -> Expr {
    Expr::bin(BinOp::Same, to_int32(e.clone()), e.clone())
}

/// Whether [`checked`] reads an operand twice.
pub(super) fn checked_twice(op: ArithOp, repr: Repr, rhs: &Expr) -> bool {
    repr == Repr::Int
        && matches!(op, ArithOp::Div | ArithOp::Rem | ArithOp::Shr)
        && literal(rhs).is_some()
}

/// Integer arithmetic that panics at `loc`.
pub(super) fn checked(
    cx: &mut Unit<'_>,
    op: ArithOp,
    a: Expr,
    b: Expr,
    repr: Repr,
    loc: Expr,
) -> Result<Expr, Ice> {
    if is_big(repr) {
        return checked_big(cx, op, a, b, repr, loc);
    }
    let bounds = range(repr);
    let bits = i64::from(repr.int_bits().unwrap_or(32));
    let signed = repr.is_signed_int();
    let by = literal(&b);
    // The result `t`, if it fits.
    let fit = |cx: &mut Unit<'_>, t: Expr, loc: Expr| -> Result<Expr, Ice> {
        Ok(match bounds {
            Some((low, high)) => {
                Expr::call(cx.rt("$cr")?, vec![t, Expr::int(low), Expr::int(high), loc])
            }
            None => Expr::cond(
                Expr::bin(
                    BinOp::Same,
                    Expr::SetTemp(Box::new(t)),
                    // A comparison reads its sides in order.
                    Expr::bin(BinOp::BitOr, Expr::Temp, Expr::int(0)),
                ),
                Expr::Temp,
                Expr::call(cx.rt("$ck")?, vec![Expr::Temp, loc]),
            ),
        })
    };
    match op {
        ArithOp::Add => fit(cx, Expr::bin(BinOp::Add, a, b), loc),
        ArithOp::Sub => fit(cx, Expr::bin(BinOp::Sub, a, b), loc),
        ArithOp::Mul => {
            let t = Expr::bin(BinOp::Mul, a, b);
            // A factor of zero and a negative one make `-0`.
            let t = if repr.is_unsigned_int() || by.is_some_and(|n| n > 0) {
                t
            } else {
                Expr::bin(BinOp::Add, t, Expr::int(0))
            };
            fit(cx, t, loc)
        }
        ArithOp::Div | ArithOp::Rem => {
            let quotient = op == ArithOp::Div;
            let name = if quotient { "$div" } else { "$rem" };
            if let Some(by) = by
                && by > 0
            {
                let sign = if quotient { BinOp::Div } else { BinOp::Rem };
                let t = Expr::bin(sign, a.clone(), b.clone());
                return Ok(if repr == Repr::Int {
                    let helper = cx.rt(name)?;
                    Expr::cond(
                        is_int32(&a),
                        to_int32(t),
                        Expr::call(helper, vec![a, b, loc]),
                    )
                } else if signed {
                    to_int32(t)
                } else if !quotient {
                    t
                } else if repr == Repr::U32 {
                    Expr::bin(BinOp::UShr, t, Expr::int(0))
                } else {
                    to_int32(t)
                });
            }
            let t = Expr::call(cx.rt(name)?, vec![a, b, loc.clone()]);
            // The least integer by -1 is one more than the greatest.
            if quotient && signed && bounds.is_some() {
                return fit(cx, t, loc);
            }
            Ok(t)
        }
        ArithOp::Shl => {
            if let Some(n) = by
                && (0..bits.min(53)).contains(&n)
            {
                let factor = u32::try_from(n)
                    .ok()
                    .and_then(|n| 1_i64.checked_shl(n))
                    .ok_or_else(|| Ice::new("a shift is too wide"))?;
                return fit(cx, Expr::bin(BinOp::Mul, a, Expr::int(factor)), loc);
            }
            shift(cx, "$shl", a, b, repr, loc)
        }
        ArithOp::Shr => {
            if let Some(n) = by
                && (0..bits.min(32)).contains(&n)
            {
                return Ok(if repr == Repr::Int {
                    Expr::cond(
                        is_int32(&a),
                        Expr::bin(BinOp::Shr, a.clone(), b.clone()),
                        Expr::call(cx.runtime("num.mjs", "$shr")?, vec![a, b, loc]),
                    )
                } else if signed {
                    Expr::bin(BinOp::Shr, a, b)
                } else {
                    Expr::bin(BinOp::UShr, a, b)
                });
            }
            shift(cx, "$shr", a, b, repr, loc)
        }
    }
}

/// A shift by an amount that is not known.
fn shift(
    cx: &mut Unit<'_>,
    name: &str,
    a: Expr,
    b: Expr,
    repr: Repr,
    loc: Expr,
) -> Result<Expr, Ice> {
    if repr == Repr::Int {
        return Ok(Expr::call(cx.runtime("num.mjs", name)?, vec![a, b, loc]));
    }
    let bits = i64::from(repr.int_bits().unwrap_or(32));
    let f = cx.runtime("num.mjs", &format!("{name}S"))?;
    Ok(Expr::call(
        f,
        vec![a, b, Expr::int(bits), Expr::Bool(repr.is_signed_int()), loc],
    ))
}

fn checked_big(
    cx: &mut Unit<'_>,
    op: ArithOp,
    a: Expr,
    b: Expr,
    repr: Repr,
    loc: Expr,
) -> Result<Expr, Ice> {
    let check = cx.rt(if repr == Repr::I64 {
        "$ckI64"
    } else {
        "$ckU64"
    })?;
    let wide = |op| Expr::bin(op, a.clone(), b.clone());
    Ok(match op {
        ArithOp::Add => Expr::call(check, vec![wide(BinOp::Add), loc]),
        ArithOp::Sub => Expr::call(check, vec![wide(BinOp::Sub), loc]),
        ArithOp::Mul => Expr::call(check, vec![wide(BinOp::Mul), loc]),
        ArithOp::Div => {
            let t = Expr::call(cx.rt("$divB")?, vec![a, b, loc.clone()]);
            if repr == Repr::I64 {
                Expr::call(check, vec![t, loc])
            } else {
                t
            }
        }
        ArithOp::Rem => Expr::call(cx.rt("$remB")?, vec![a, b, loc]),
        ArithOp::Shl | ArithOp::Shr => {
            let name = match (op, repr) {
                (ArithOp::Shl, Repr::I64) => "$shlI64",
                (ArithOp::Shl, _) => "$shlU64",
                (_, Repr::I64) => "$shrI64",
                _ => "$shrU64",
            };
            Expr::call(cx.runtime("num.mjs", name)?, vec![a, b, loc])
        }
    })
}

/// Arithmetic modulo the width. An `Int` panics when the 64 bits are no
/// `Int` of JS (D-037).
pub(super) fn wrapping(
    cx: &mut Unit<'_>,
    op: ArithOp,
    a: Expr,
    b: Expr,
    repr: Repr,
    loc: Expr,
) -> Result<Expr, Ice> {
    let sign = match op {
        ArithOp::Add => BinOp::Add,
        ArithOp::Sub => BinOp::Sub,
        ArithOp::Mul => BinOp::Mul,
        ArithOp::Div | ArithOp::Rem | ArithOp::Shl | ArithOp::Shr => {
            return Err(Ice::new("only sums, differences and products wrap"));
        }
    };
    let product = op == ArithOp::Mul;
    Ok(match repr {
        Repr::Int => {
            let name = match op {
                ArithOp::Add => "$wrapAdd",
                ArithOp::Sub => "$wrapSub",
                ArithOp::Mul | ArithOp::Div | ArithOp::Rem | ArithOp::Shl | ArithOp::Shr => {
                    "$wrapMul"
                }
            };
            Expr::call(cx.runtime("num.mjs", name)?, vec![a, b, loc])
        }
        Repr::I64 | Repr::U64 => {
            let name = if repr == Repr::I64 {
                "asIntN"
            } else {
                "asUintN"
            };
            global("BigInt", name, vec![Expr::int(64), Expr::bin(sign, a, b)])
        }
        Repr::I32 if !product => to_int32(Expr::bin(sign, a, b)),
        Repr::U32 if !product => Expr::bin(BinOp::UShr, Expr::bin(sign, a, b), Expr::int(0)),
        Repr::I32 => global("Math", "imul", vec![a, b]),
        Repr::U32 => Expr::bin(
            BinOp::UShr,
            global("Math", "imul", vec![a, b]),
            Expr::int(0),
        ),
        Repr::U8 | Repr::U16 => Expr::bin(
            BinOp::BitAnd,
            if product {
                global("Math", "imul", vec![a, b])
            } else {
                Expr::bin(sign, a, b)
            },
            Expr::int(if repr == Repr::U8 { 255 } else { 65_535 }),
        ),
        Repr::I8 | Repr::I16 => {
            let rest = Expr::int(if repr == Repr::I8 { 24 } else { 16 });
            let t = if product {
                global("Math", "imul", vec![a, b])
            } else {
                Expr::bin(sign, a, b)
            };
            Expr::bin(BinOp::Shr, Expr::bin(BinOp::Shl, t, rest.clone()), rest)
        }
        Repr::Value | Repr::Float | Repr::Bool | Repr::F32 => {
            return Err(Ice::new(format!("wrapping arithmetic on {repr}")));
        }
    })
}

/// A function of a JS global, which has no effect.
pub(super) fn global(object: &str, name: &str, args: Vec<Expr>) -> Expr {
    let object = Expr::Num(object.into());
    let f = if name.is_empty() {
        object
    } else {
        object.member(name)
    };
    Expr::Pure(Box::new(f), args)
}

/// A bit operation. One on `Int` panics when the result is no `Int` of JS.
pub(super) fn bitwise(
    cx: &mut Unit<'_>,
    op: BitOp,
    a: Expr,
    b: Expr,
    repr: Repr,
    loc: Expr,
) -> Result<Expr, Ice> {
    let (sign, name) = match op {
        BitOp::And => (BinOp::BitAnd, "$and"),
        BitOp::Or => (BinOp::BitOr, "$or"),
        BitOp::Xor => (BinOp::BitXor, "$xor"),
    };
    if repr == Repr::Int {
        // The low bits of a mask without higher ones are all that counts.
        let small = |e: &Expr| literal(e).is_some_and(|n| (0..=2_147_483_647).contains(&n));
        if op == BitOp::And && (small(&a) || small(&b)) {
            return Ok(Expr::bin(sign, a, b));
        }
        return Ok(Expr::call(cx.runtime("num.mjs", name)?, vec![a, b, loc]));
    }
    let t = Expr::bin(sign, a, b);
    Ok(if repr == Repr::U32 {
        Expr::bin(BinOp::UShr, t, Expr::int(0))
    } else {
        t
    })
}

const fn is_float(repr: Repr) -> bool {
    matches!(repr, Repr::Float | Repr::F32)
}

/// Whether [`compare`] reads an operand twice.
pub(super) fn compare_twice(repr: Repr, a: &Expr, b: &Expr) -> bool {
    is_float(repr) && !is_float_literal(a) && !is_float_literal(b)
}

/// A comparison. On floats NaN equals NaN and is above every other number
/// (D-135).
pub(super) fn compare(op: CmpOp, a: Expr, b: Expr, repr: Repr) -> Expr {
    let sign = match op {
        CmpOp::Eq => BinOp::Same,
        CmpOp::Ne => BinOp::NotSame,
        CmpOp::Lt => BinOp::Lt,
        CmpOp::Le => BinOp::Le,
        CmpOp::Gt => BinOp::Gt,
        CmpOp::Ge => BinOp::Ge,
    };
    if !is_float(repr) {
        return Expr::bin(sign, a, b);
    }
    let not = |e| Expr::Un(UnOp::Not, Box::new(e));
    // With a number on the one side, only the other can be NaN, and every
    // comparison of JS with NaN is false.
    if is_float_literal(&b) {
        return match op {
            CmpOp::Eq | CmpOp::Ne | CmpOp::Lt | CmpOp::Le => Expr::bin(sign, a, b),
            CmpOp::Gt => not(Expr::bin(BinOp::Le, a, b)),
            CmpOp::Ge => not(Expr::bin(BinOp::Lt, a, b)),
        };
    }
    if is_float_literal(&a) {
        return match op {
            CmpOp::Eq | CmpOp::Ne | CmpOp::Gt | CmpOp::Ge => Expr::bin(sign, a, b),
            CmpOp::Lt => not(Expr::bin(BinOp::Ge, a, b)),
            CmpOp::Le => not(Expr::bin(BinOp::Gt, a, b)),
        };
    }
    let is_nan = |e: &Expr| Expr::bin(BinOp::NotSame, e.clone(), e.clone());
    let is_number = |e: &Expr| Expr::bin(BinOp::Same, e.clone(), e.clone());
    let or = |a, b| Expr::bin(BinOp::Or, a, b);
    let and = |a, b| Expr::bin(BinOp::And, a, b);
    let plain = Expr::bin(sign, a.clone(), b.clone());
    match op {
        CmpOp::Eq => or(plain, and(is_nan(&a), is_nan(&b))),
        CmpOp::Ne => and(plain, or(is_number(&a), is_number(&b))),
        CmpOp::Lt => or(plain, and(is_nan(&b), is_number(&a))),
        CmpOp::Gt => or(plain, and(is_nan(&a), is_number(&b))),
        CmpOp::Le => or(plain, is_nan(&b)),
        CmpOp::Ge => or(plain, is_nan(&a)),
    }
}

/// `t` as a float of `repr`.
fn rounded(t: Expr, repr: Repr) -> Expr {
    if repr == Repr::F32 {
        global("Math", "fround", vec![t])
    } else {
        t
    }
}

pub(super) fn float_arith(op: ArithOp, a: Expr, b: Expr, repr: Repr) -> Result<Expr, Ice> {
    let sign = match op {
        ArithOp::Add => BinOp::Add,
        ArithOp::Sub => BinOp::Sub,
        ArithOp::Mul => BinOp::Mul,
        ArithOp::Div => BinOp::Div,
        ArithOp::Rem => BinOp::Rem,
        ArithOp::Shl | ArithOp::Shr => return Err(Ice::new("a shift of a float")),
    };
    Ok(rounded(Expr::bin(sign, a, b), repr))
}

pub(super) fn float_sqrt(a: Expr, repr: Repr) -> Expr {
    rounded(global("Math", "sqrt", vec![a]), repr)
}

/// A conversion that cannot fail ([`Repr::converts_exactly`]).
pub(super) fn convert(cx: &mut Unit<'_>, a: Expr, from: Repr, to: Repr) -> Result<Expr, Ice> {
    Ok(match (is_big(from), to) {
        (false, Repr::I64 | Repr::U64) => global("BigInt", "", vec![a]),
        (true, Repr::I64 | Repr::U64) => a,
        // Two roundings may give another number than one.
        (true, Repr::F32) => Expr::pure(cx.runtime("num.mjs", "$f32OfBig")?, vec![a]),
        (true, Repr::Int) => Expr::call(cx.runtime("num.mjs", "$intOfBig")?, vec![a]),
        (true, _) => global("Number", "", vec![a]),
        (false, Repr::F32) => rounded(a, to),
        (false, _) => a,
    })
}

/// `-a` on a float.
pub(super) fn negated(a: Expr) -> Expr {
    Expr::Un(UnOp::Neg, Box::new(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_keep_every_digit() {
        let text = |x| {
            let Expr::Num(n) = float(x) else {
                panic!("{x} is no number");
            };
            n
        };
        assert_eq!(&*text(2.0), "2");
        assert_eq!(&*text(-0.0), "-0");
        assert_eq!(&*text(0.1), "0.1");
        assert_eq!(&*text(1e300), "1e300");
        assert_eq!(&*text(f64::INFINITY), "Infinity");
    }
}
