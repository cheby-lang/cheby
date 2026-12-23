//! SMT-LIB text for the prover of `cheby verify` (§13.14.6): symbols,
//! literals and the few operators the encoding builds terms with.
//!
//! Terms are plain SMT-LIB 2.6 text, as Z3 reads it. Every name the
//! encoding makes is a quoted symbol, `|…|`, so a Cheby path such as
//! `app::geo::Point` is a symbol as it is.

use std::fmt::Write as _;

/// What the name of a constructor ends with that only the solver has (D-3030):
/// no name of Cheby holds a space.
pub(crate) const EXTRA: &str = ".(no value)";

/// The symbol for `name`, quoted: a quoted symbol holds any printable
/// character but `|` and `\`, which become `/`.
#[must_use]
pub(crate) fn sym(name: &str) -> String {
    let mut out = String::with_capacity(name.len().saturating_add(2));
    out.push('|');
    for c in name.chars() {
        out.push(match c {
            '|' | '\\' => '/',
            c if c.is_control() => ' ',
            c => c,
        });
    }
    out.push('|');
    out
}

/// `(f a b …)`, or `f` alone without arguments.
#[must_use]
pub(crate) fn app(f: &str, args: &[String]) -> String {
    if args.is_empty() {
        return f.to_owned();
    }
    let mut out = format!("({f}");
    for arg in args {
        out.push(' ');
        out.push_str(arg);
    }
    out.push(')');
    out
}

/// The conjunction of `terms`: `true` for none.
#[must_use]
pub(crate) fn and(terms: &[String]) -> String {
    match terms {
        [] => "true".to_owned(),
        [one] => one.clone(),
        _ => app("and", terms),
    }
}

/// The disjunction of `terms`: `false` for none.
#[must_use]
pub(crate) fn or(terms: &[String]) -> String {
    match terms {
        [] => "false".to_owned(),
        [one] => one.clone(),
        _ => app("or", terms),
    }
}

/// `(not t)`.
#[must_use]
pub(crate) fn not(term: &str) -> String {
    match term {
        "true" => "false".to_owned(),
        "false" => "true".to_owned(),
        _ => format!("(not {term})"),
    }
}

/// `(=> a b)`.
#[must_use]
pub(crate) fn implies(a: &str, b: &str) -> String {
    if a == "true" {
        return b.to_owned();
    }
    format!("(=> {a} {b})")
}

/// `(= a b)`.
#[must_use]
pub(crate) fn eq(a: &str, b: &str) -> String {
    format!("(= {a} {b})")
}

/// `(ite c a b)`.
#[must_use]
pub(crate) fn ite(c: &str, a: &str, b: &str) -> String {
    match c {
        "true" => a.to_owned(),
        "false" => b.to_owned(),
        _ => format!("(ite {c} {a} {b})"),
    }
}

/// An integer literal: `(- 5)` for a negative one.
#[must_use]
pub(crate) fn int(value: i128) -> String {
    if value < 0 {
        format!("(- {})", value.unsigned_abs())
    } else {
        value.to_string()
    }
}

/// Whether a string literal can hold `c`.
///
/// SMT-LIB's characters end at U+2FFFF, and the solver reads an escape past
/// it as the characters that write it. Cheby's go on to U+10FFFF, so what is
/// true of every string of the solver can be false of one of Cheby: that no
/// character is greater than U+2FFFF, or that none is between U+2FFFE and
/// another. A proof compares strings by the order of their characters alone,
/// so it holds of Cheby's too when there is room above the greatest character
/// that a query writes: the greater ones that a counterexample needs, two for
/// each comparison, then stand for characters of the solver in the same order.
/// The limit is the last character of plane 2 that Unicode has assigned, which
/// leaves 1504 above it (D-2964).
#[must_use]
pub(crate) fn is_char(c: char) -> bool {
    u32::from(c) <= 0x2_fa1f
}

/// A string literal of SMT-LIB 2.6: printable ASCII as it is, `"` doubled,
/// and every other character, `\` included, as `\u{…}`.
#[must_use]
pub(crate) fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\"\""),
            ' '..='~' if c != '\\' => out.push(c),
            _ => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
        }
    }
    out.push('"');
    out
}

/// A `Float` literal, by its bits.
#[must_use]
pub(crate) fn float64(value: f64) -> String {
    let bits = value.to_bits();
    let sign = bits >> 63;
    let exponent = (bits >> 52) & 0x7ff;
    let mantissa = bits & 0x000f_ffff_ffff_ffff;
    format!("(fp #b{sign:01b} #b{exponent:011b} #b{mantissa:052b})")
}

/// An `F32` literal, by its bits.
#[must_use]
pub(crate) fn float32(value: f32) -> String {
    let bits = value.to_bits();
    let sign = bits >> 31;
    let exponent = (bits >> 23) & 0xff;
    let mantissa = bits & 0x007f_ffff;
    format!("(fp #b{sign:01b} #b{exponent:08b} #b{mantissa:023b})")
}

/// An S-expression of the solver's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Sexp {
    /// A symbol, a number, a `#b…` or `#x…` literal, with a quoted symbol's
    /// bars removed.
    Atom(String),
    /// A string literal, its escapes decoded.
    Str(String),
    List(Vec<Sexp>),
}

impl Sexp {
    /// The atom's text.
    #[must_use]
    pub(crate) fn atom(&self) -> Option<&str> {
        match self {
            Self::Atom(text) => Some(text),
            Self::Str(_) | Self::List(_) => None,
        }
    }

    /// Whether the value holds one that is no value of the language (D-3030).
    #[must_use]
    pub(crate) fn holds_extra(&self) -> bool {
        match self {
            Self::Atom(text) => text.ends_with(EXTRA),
            Self::Str(_) => false,
            Self::List(items) => items.iter().any(Self::holds_extra),
        }
    }

    /// The sort of a value in this one that is none of the language.
    fn extra_sort(&self) -> Option<&str> {
        match self {
            Self::Atom(text) => text.strip_suffix(EXTRA),
            Self::Str(_) => None,
            Self::List(items) => items.iter().find_map(Self::extra_sort),
        }
    }

    /// A value of the language in this one that has the sort which `of` lacks
    /// a value of.
    #[must_use]
    pub(crate) fn stand_in(&self, of: &Self) -> Option<Self> {
        let sort = of.extra_sort()?;
        let is_one = |name: &str| {
            name.strip_prefix(sort)
                .is_some_and(|rest| rest.starts_with('.'))
        };
        match self {
            Self::Atom(text) => (is_one(text) && !self.holds_extra()).then(|| self.clone()),
            Self::Str(_) => None,
            Self::List(items) => {
                let built = items.first().and_then(Self::atom).is_some_and(is_one);
                if built && !self.holds_extra() {
                    return Some(self.clone());
                }
                items.iter().find_map(|item| item.stand_in(of))
            }
        }
    }

    /// The value with `with` in the place of each one that is no value of the
    /// language.
    #[must_use]
    pub(crate) fn replace_extra(&self, with: &Self) -> Self {
        match self {
            Self::Atom(text) if text.ends_with(EXTRA) => with.clone(),
            Self::Atom(_) | Self::Str(_) => self.clone(),
            Self::List(items) => {
                Self::List(items.iter().map(|item| item.replace_extra(with)).collect())
            }
        }
    }

    /// The value without the elements of its lists that are no value of the
    /// language, as far as that alone makes it one.
    #[must_use]
    pub(crate) fn without_extra(&self) -> Self {
        let Self::List(items) = self else {
            return self.clone();
        };
        let items: Vec<Self> = items.iter().map(Self::without_extra).collect();
        let head = items.first().and_then(Self::atom);
        if head == Some("seq.unit")
            && let Some(sort) = items
                .get(1)
                .and_then(Self::atom)
                .and_then(|name| name.strip_suffix(EXTRA))
        {
            return Self::List(vec![
                Self::Atom("as".to_owned()),
                Self::Atom("seq.empty".to_owned()),
                Self::List(vec![
                    Self::Atom("Seq".to_owned()),
                    Self::Atom(sort.to_owned()),
                ]),
            ]);
        }
        Self::List(items)
    }

    /// The value as a term of a new query, `None` for one the solver made
    /// up, such as an element of a declared sort or an array.
    #[must_use]
    pub(crate) fn restate(&self) -> Option<String> {
        match self {
            Self::Atom(text) => {
                if text.contains("!val!") || text == "lambda" || text == "as-array" {
                    None
                } else if !text.is_empty()
                    && text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "~!@$%^&*_-+=<>.?/#".contains(c))
                {
                    Some(text.clone())
                } else {
                    Some(sym(text))
                }
            }
            Self::Str(text) => Some(string(text)),
            Self::List(items) => {
                let items: Option<Vec<String>> = items.iter().map(Self::restate).collect();
                Some(format!("({})", items?.join(" ")))
            }
        }
    }
}

/// Every S-expression of `text`, in order. A malformed tail is dropped.
#[must_use]
pub(crate) fn parse(text: &str) -> Vec<Sexp> {
    let mut chars = text.chars().peekable();
    let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
    while let Some(c) = chars.next() {
        match c {
            '(' => stack.push(Vec::new()),
            ')' => {
                if stack.len() > 1
                    && let Some(done) = stack.pop()
                    && let Some(parent) = stack.last_mut()
                {
                    parent.push(Sexp::List(done));
                }
            }
            '"' => {
                let mut value = String::new();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            value.push('"');
                        } else {
                            break;
                        }
                    } else {
                        value.push(c);
                    }
                }
                if let Some(top) = stack.last_mut() {
                    top.push(Sexp::Str(decode_escapes(&value)));
                }
            }
            '|' => {
                let mut value = String::new();
                for c in chars.by_ref() {
                    if c == '|' {
                        break;
                    }
                    value.push(c);
                }
                if let Some(top) = stack.last_mut() {
                    top.push(Sexp::Atom(value));
                }
            }
            ';' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => {
                let mut value = String::from(c);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || next == '(' || next == ')' || next == '"' {
                        break;
                    }
                    value.push(next);
                    chars.next();
                }
                if let Some(top) = stack.last_mut() {
                    top.push(Sexp::Atom(value));
                }
            }
        }
    }
    stack.into_iter().next().unwrap_or_default()
}

/// The text of an SMT-LIB string literal with its `\u{…}` escapes decoded.
fn decode_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\\u{") {
        out.push_str(rest.get(..at).unwrap_or_default());
        let after = rest.get(at.saturating_add(3)..).unwrap_or_default();
        let Some(end) = after.find('}') else {
            out.push_str(rest.get(at..).unwrap_or_default());
            return out;
        };
        let digits = after.get(..end).unwrap_or_default();
        match u32::from_str_radix(digits, 16)
            .ok()
            .and_then(char::from_u32)
        {
            Some(c) => out.push(c),
            None => out.push_str(
                rest.get(at..at.saturating_add(4).saturating_add(end))
                    .unwrap_or_default(),
            ),
        }
        rest = after.get(end.saturating_add(1)..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_are_smt_lib() {
        assert_eq!(int(-5), "(- 5)");
        assert_eq!(int(65_535), "65535");
        assert_eq!(string("a\"b\\c\u{1b}é"), "\"a\"\"b\\u{5c}c\\u{1b}\\u{e9}\"");
        assert_eq!(sym("app::geo::Point<Int>"), "|app::geo::Point<Int>|");
        assert_eq!(sym("a|b"), "|a/b|");
        assert_eq!(
            float64(1.5),
            "(fp #b0 #b01111111111 #b1000000000000000000000000000000000000000000000000000)"
        );
        assert_eq!(and(&[]), "true");
        assert_eq!(not("true"), "false");
    }

    #[test]
    fn output_parses_back() {
        let parsed = parse("sat\n((|port| (- 3))\n (s \"a\"\"b\\u{1b}\"))\n");
        assert_eq!(parsed.first().and_then(Sexp::atom), Some("sat"));
        let Some(Sexp::List(pairs)) = parsed.get(1) else {
            panic!("no pairs in {parsed:?}");
        };
        let Some(Sexp::List(first)) = pairs.first() else {
            panic!("no first pair in {pairs:?}");
        };
        assert_eq!(first.first().and_then(Sexp::atom), Some("port"));
        assert_eq!(
            first.get(1).and_then(Sexp::restate).as_deref(),
            Some("(- 3)")
        );
        let Some(Sexp::List(second)) = pairs.get(1) else {
            panic!("no second pair in {pairs:?}");
        };
        assert_eq!(second.get(1), Some(&Sexp::Str("a\"b\u{1b}".to_owned())));
    }

    /// A value of the solver's answer is restated as a term of a new query,
    /// but not an element of a declared sort (D-2852).
    #[test]
    fn values_are_restated() {
        let parsed = parse("(|Option<Int>.Some| 3) |app::T!val!0| \"a\"");
        let restated: Vec<Option<String>> = parsed.iter().map(Sexp::restate).collect();
        assert_eq!(
            restated,
            [
                Some("(Option<Int>.Some 3)".to_owned()),
                None,
                Some("\"a\"".to_owned())
            ]
        );
        let quoted = parse("|app::geo::Point.Point|");
        assert_eq!(
            quoted.first().and_then(Sexp::restate).as_deref(),
            Some("|app::geo::Point.Point|")
        );
    }
}
