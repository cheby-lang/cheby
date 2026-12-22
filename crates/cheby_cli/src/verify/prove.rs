//! Runs the obligations of the verified modules through the solver and
//! turns its answers into the report of §13.14.3: a diagnostic for each
//! obligation that is not proved, with the values that break it, and a
//! `test` block that fails the same way when Cheby literals can write them
//! (D-2354, D-2547).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use cheby_diag::{Diagnostic, codes};
use cheby_iface::{Ty, TyKind};
use rustc_hash::FxHashMap;

use super::encode::{Input, Kind, Obligation};
use super::program::Program;
use super::smt::{self, Sexp};
use super::sorts::CtorView;

/// What the solver said about one obligation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Proved,
    /// The solver found values that break it: each input's name and, when
    /// Cheby can write it, its value.
    Disproved(Vec<(String, Option<String>)>),
    /// Not proved within the limit, or not stated, with the reason.
    Unknown(String),
    /// A rule of verified modules that the code breaks.
    Rule,
    /// Not asked: the function's precondition cannot hold (D-2671).
    Skipped,
}

/// Runs every obligation through the solver at `z3`, at most `jobs` at a
/// time; the outcomes are in the obligations' order.
pub(crate) fn run(
    z3: &Path,
    obligations: &[Obligation],
    ctors: &FxHashMap<String, CtorView>,
    jobs: usize,
) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let mut outcomes: Vec<Option<Outcome>> = vec![None; obligations.len()];
    let jobs = jobs.clamp(1, obligations.len().max(1));
    let results: Vec<Vec<(usize, Outcome)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..jobs)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(obligation) = obligations.get(i) else {
                            break;
                        };
                        done.push((i, outcome(z3, obligation, ctors)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });
    for (i, outcome) in results.into_iter().flatten() {
        if let Some(slot) = outcomes.get_mut(i) {
            *slot = Some(outcome);
        }
    }
    outcomes
        .into_iter()
        .map(|o| o.unwrap_or_else(|| Outcome::Unknown("the solver did not run".to_owned())))
        .collect()
}

/// The outcome of one obligation.
fn outcome(z3: &Path, obligation: &Obligation, ctors: &FxHashMap<String, CtorView>) -> Outcome {
    if obligation.kind == Kind::Rule {
        return Outcome::Rule;
    }
    let query = match &obligation.query {
        Ok(query) => query,
        Err(why) => return Outcome::Unknown(format!("the prover cannot state it: {}", why.0)),
    };
    let output = match solve(z3, query) {
        Ok(output) => output,
        Err(e) => return Outcome::Unknown(e),
    };
    let mut lines = output.splitn(2, '\n');
    let answer = lines.next().unwrap_or_default().trim();
    if obligation.kind == Kind::Satisfiable {
        // Only a precondition that is shown to be impossible is an error.
        return if answer == "unsat" {
            Outcome::Rule
        } else {
            Outcome::Proved
        };
    }
    match answer {
        "unsat" => Outcome::Proved,
        "sat" => {
            let model = lines.next().unwrap_or_default();
            Outcome::Disproved(values(model, &obligation.inputs, ctors))
        }
        "unknown" => Outcome::Unknown("the solver reached its limit".to_owned()),
        other => Outcome::Unknown(format!("the solver answered `{}`", other.escape_debug())),
    }
}

/// Runs the solver on `query` and returns what it printed.
fn solve(z3: &Path, query: &str) -> Result<String, String> {
    let mut child = Command::new(z3)
        .args(["-smt2", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("the solver did not run: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(query.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("the solver did not run: {e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The values of `inputs` in the model `text` that `get-value` printed.
fn values(
    text: &str,
    inputs: &[Input],
    ctors: &FxHashMap<String, CtorView>,
) -> Vec<(String, Option<String>)> {
    let parsed = smt::parse(text);
    let mut found: FxHashMap<String, &Sexp> = FxHashMap::default();
    if let Some(pairs) = parsed.first().and_then(Sexp::list) {
        for pair in pairs {
            if let Some([name, value]) = pair.list()
                && let Some(name) = name.atom()
            {
                found.insert(name.to_owned(), value);
            }
        }
    }
    inputs
        .iter()
        .map(|input| {
            let raw = input.smt.trim_matches('|');
            let value = found.get(raw).and_then(|v| literal(v, ctors));
            (input.name.clone(), value)
        })
        .collect()
}

/// `value` as a Cheby literal, or `None` when Cheby cannot write it.
pub(crate) fn literal(value: &Sexp, ctors: &FxHashMap<String, CtorView>) -> Option<String> {
    match value {
        Sexp::Str(text) => Some(string_literal(text)),
        Sexp::Atom(atom) => {
            if atom == "true" || atom == "false" {
                return Some(atom.clone());
            }
            if let Ok(n) = atom.parse::<i128>() {
                return writable(n).then(|| int_literal(n));
            }
            let view = ctors.get(atom.as_str())?;
            view.fields.is_empty().then(|| view.name.clone())
        }
        Sexp::List(items) => {
            let (head, rest) = items.split_first()?;
            match head {
                Sexp::Atom(f) if f == "-" => {
                    let [n] = rest else { return None };
                    let n = n.atom()?.parse::<i128>().ok()?.checked_neg()?;
                    writable(n).then(|| int_literal(n))
                }
                Sexp::Atom(f) if f == "fp" => float_literal(rest),
                Sexp::Atom(f) if f == "_" => match rest.first().and_then(Sexp::atom) {
                    Some("+zero") => Some("0.0".to_owned()),
                    Some("-zero") => Some("-0.0".to_owned()),
                    _ => None,
                },
                Sexp::Atom(f) if f == "seq.unit" => {
                    let [elem] = rest else { return None };
                    Some(format!("[{}]", literal(elem, ctors)?))
                }
                Sexp::Atom(f) if f == "seq.++" => {
                    let mut elems = Vec::new();
                    for part in rest {
                        let text = literal(part, ctors)?;
                        let inner = text.strip_prefix('[')?.strip_suffix(']')?;
                        if !inner.is_empty() {
                            elems.push(inner.to_owned());
                        }
                    }
                    Some(format!("[{}]", elems.join(", ")))
                }
                Sexp::Atom(f) if f == "as" => (rest.first().and_then(Sexp::atom)
                    == Some("seq.empty"))
                .then(|| "[]".to_owned()),
                Sexp::Atom(f) => {
                    let view = ctors.get(f.as_str())?;
                    let mut fields = Vec::new();
                    for part in rest {
                        fields.push(literal(part, ctors)?);
                    }
                    Some(view.write(&fields))
                }
                Sexp::Str(_) | Sexp::List(_) => None,
            }
        }
    }
}

/// Whether a test can write the integer `n` as a literal on every target:
/// a literal of `Int` past JS's safe range is an error in a package with
/// the `js` target (§3.3.1), and the type of a value inside a constructor
/// is not known here, so the bound is the same for every integer (D-2850).
fn writable(n: i128) -> bool {
    let max = (1_i128 << 53).saturating_sub(1);
    n.abs() <= max
}

/// An integer as Cheby writes it, with `_` between groups of three digits
/// in a number of five or more digits (D-1953).
pub(crate) fn int_literal(n: i128) -> String {
    let digits = n.unsigned_abs().to_string();
    let grouped = if digits.len() >= 5 {
        let mut out = String::new();
        let first = digits.len() % 3;
        for (i, c) in digits.chars().enumerate() {
            if i != 0 && i % 3 == first {
                out.push('_');
            }
            out.push(c);
        }
        out
    } else {
        digits
    };
    if n < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// A string as a Cheby literal (§2.4.4).
pub(crate) fn string_literal(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `(fp sign exponent significand)` as a Cheby float literal.
fn float_literal(parts: &[Sexp]) -> Option<String> {
    let [sign, exponent, significand] = parts else {
        return None;
    };
    let bits = |s: &Sexp| -> Option<(u64, usize)> {
        let atom = s.atom()?;
        if let Some(b) = atom.strip_prefix("#b") {
            Some((u64::from_str_radix(b, 2).ok()?, b.len()))
        } else if let Some(h) = atom.strip_prefix("#x") {
            Some((u64::from_str_radix(h, 16).ok()?, h.len().checked_mul(4)?))
        } else {
            None
        }
    };
    let (sign, _) = bits(sign)?;
    let (exponent, exponent_width) = bits(exponent)?;
    let (significand, significand_width) = bits(significand)?;
    let value = match (exponent_width, significand_width) {
        (11, 52) => f64::from_bits(sign << 63 | exponent << 52 | significand),
        (8, 23) => {
            let bits = u32::try_from(sign << 31 | exponent << 23 | significand).ok()?;
            f64::from(f32::from_bits(bits))
        }
        _ => return None,
    };
    if !value.is_finite() {
        return None;
    }
    let text = format!("{value:?}");
    Some(if text.contains('.') {
        text
    } else if let Some(at) = text.find('e') {
        format!(
            "{}.0{}",
            text.get(..at).unwrap_or_default(),
            text.get(at..).unwrap_or_default()
        )
    } else {
        format!("{text}.0")
    })
}

/// The `test` block that calls the proved function with the values that
/// break it (D-2547), or `None` when one of them cannot be written.
pub(crate) fn test_block(
    function: &str,
    values: &[(String, Option<String>)],
    ret: Ty,
    program: &Program<'_>,
) -> Option<String> {
    let mut args = Vec::new();
    for (_, value) in values {
        args.push(value.clone()?);
    }
    let call = format!("{function}({})", args.join(", "));
    let is_nil = matches!(program.kind(ret), TyKind::Named { .. }) && ret == Ty::NIL;
    let line = if is_nil {
        call
    } else {
        format!("let _ = {call}")
    };
    Some(format!(
        "test \"{function} is disproved\" {{\n  {line}\n}}\n"
    ))
}

/// The diagnostic of an obligation that is not proved.
pub(crate) fn diagnostic(obligation: &Obligation, outcome: &Outcome) -> Option<Diagnostic> {
    match outcome {
        Outcome::Proved | Outcome::Skipped => None,
        Outcome::Rule => Some(
            Diagnostic::new(codes::VERIFY_RULE, &obligation.message)
                .with_primary(obligation.span, &obligation.label),
        ),
        Outcome::Disproved(values) => {
            let mut d = Diagnostic::new(codes::DISPROVED, &obligation.message)
                .with_primary(obligation.span, &obligation.label);
            if !values.is_empty() {
                let shown: Vec<String> = values
                    .iter()
                    .map(|(name, value)| match value {
                        Some(value) => format!("{name} = {value}"),
                        None => format!("{name} = a value Cheby cannot write"),
                    })
                    .collect();
                d = d.with_note(format!("it fails with {}", shown.join(", ")));
            }
            Some(d)
        }
        Outcome::Unknown(why) => Some(
            Diagnostic::new(codes::NOT_PROVED, &obligation.message)
                .with_primary(obligation.span, &obligation.label)
                .with_note(format!("not proved: {why}")),
        ),
    }
}
