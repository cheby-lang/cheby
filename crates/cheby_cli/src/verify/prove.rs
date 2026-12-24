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
use super::ground;
use super::program::Program;
use super::relevant;
use super::smt::{self, Sexp};
use super::sorts::CtorView;

/// The value of one input in a counterexample.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Value {
    /// The parameter's name.
    pub(crate) name: String,
    /// The literal the note shows, when Cheby can write the value.
    pub(crate) shown: Option<String>,
    /// The literal a test uses, when every target accepts it (D-2850).
    pub(crate) portable: Option<String>,
}

/// What the solver said about one obligation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Proved,
    /// The solver found values that break it, one for each input.
    Disproved(Vec<Value>),
    /// Not proved within the limit, or not stated, with the reason.
    Unknown(String),
    /// A rule of verified modules that the code breaks, or a contract that
    /// cannot hold.
    Rule,
    /// The solver cannot tell whether a contract can hold, which is no error
    /// (D-3061).
    Undecided,
    /// Not asked, since the function's precondition cannot hold (D-2671), or
    /// true of a condition whose own evaluation is not proved (D-2963): what
    /// is reported is that.
    Skipped,
}

impl Outcome {
    /// Whether nothing speaks against the obligation: it is proved, or it asks
    /// whether a contract can hold and the solver does not say no.
    #[must_use]
    pub(crate) fn stands(&self) -> bool {
        matches!(self, Self::Proved | Self::Undecided)
    }
}

/// The solver, and the answers of earlier runs (D-2354).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Asked<'a> {
    pub(crate) z3: &'a Path,
    /// What names this solver in the cache.
    pub(crate) id: &'a str,
    pub(crate) cache: &'a cheby_driver::Cache,
    /// Whether an earlier answer is taken: not by `--check` (D-2669).
    pub(crate) reads: bool,
    /// Whether the answers are kept: not those of a changed body (D-3069).
    pub(crate) writes: bool,
}

/// Runs every obligation through the solver, at most `jobs` at a time; the
/// outcomes are in the obligations' order.
pub(crate) fn run(
    asked: Asked<'_>,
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
                        done.push((i, outcome(asked, obligation, ctors)));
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

/// Whether `obligation` is proved, or for a contract, whether nothing says that
/// it cannot hold: what [`Outcome::stands`] says of the outcome, without the
/// queries that only its report needs.
pub(crate) fn stands(asked: Asked<'_>, obligation: &Obligation) -> bool {
    if matches!(obligation.kind, Kind::Rule | Kind::Satisfiable) {
        return outcome_of(asked, obligation, &FxHashMap::default()).stands();
    }
    let Ok(query) = &obligation.query else {
        return false;
    };
    if proved_by_cases(asked, query) {
        return true;
    }
    let output = answer(asked, query).unwrap_or_default();
    match output.lines().next().map(str::trim) {
        Some("unsat") => true,
        Some("unknown") => proved_by_less(asked, query),
        Some("timeout") => proved_by_fewer_cases(asked, query),
        _ => false,
    }
}

/// The outcome of one obligation. One that only a promise shows which nothing
/// proves is not proved, and the reason says whose promise it is (D-3050).
pub(crate) fn outcome(
    asked: Asked<'_>,
    obligation: &Obligation,
    ctors: &FxHashMap<String, CtorView>,
) -> Outcome {
    let found = outcome_of(asked, obligation, ctors);
    let Some(promised) = &obligation.promised else {
        return found;
    };
    if obligation.kind != Kind::Satisfiable
        && matches!(found, Outcome::Disproved(_) | Outcome::Unknown(_))
        && answer(asked, &promised.query)
            .is_ok_and(|output| output.lines().next().map(str::trim) == Some("unsat"))
    {
        let names: Vec<String> = promised.by.iter().map(|name| format!("`{name}`")).collect();
        return Outcome::Unknown(format!(
            "it rests on what a call in a clause promises, and nothing proves the promise of {}. \
             A build does not check it where the clause runs inside another check",
            names.join(", ")
        ));
    }
    found
}

fn outcome_of(
    asked: Asked<'_>,
    obligation: &Obligation,
    ctors: &FxHashMap<String, CtorView>,
) -> Outcome {
    if obligation.kind == Kind::Rule {
        return Outcome::Rule;
    }
    let query = match &obligation.query {
        Ok(query) => query,
        Err(why) => return Outcome::Unknown(format!("the prover cannot state it: {}", why.0)),
    };
    if obligation.kind != Kind::Satisfiable && proved_by_cases(asked, query) {
        return Outcome::Proved;
    }
    let output = match answer(asked, query) {
        Ok(output) => output,
        Err(e) => return Outcome::Unknown(e),
    };
    let mut lines = output.splitn(2, '\n');
    let answer = lines.next().unwrap_or_default().trim();
    if obligation.kind == Kind::Satisfiable {
        let before = obligation.vacuity.as_ref().and_then(|v| v.before.as_ref());
        return can_hold(asked, answer, before.map(String::as_str));
    }
    match answer {
        "unsat" => Outcome::Proved,
        "sat" => {
            let mut model = lines.next().unwrap_or_default().to_owned();
            if holds_extra(&model) {
                model = without_extra(asked, query, &model);
            }
            if holds_extra(&model) {
                return Outcome::Unknown(
                    "the solver found only values that no program can build: a type that holds \
                     a list of itself has one more value there"
                        .to_owned(),
                );
            }
            if let Some(confirm) = &obligation.confirm
                && !confirmed(asked, confirm, &model)
            {
                return Outcome::Unknown(
                    "the solver found values that break it, but a run with them may not: the \
                     failure rests on a value the prover does not model, such as a result that \
                     only a contract describes"
                        .to_owned(),
                );
            }
            Outcome::Disproved(values(&model, &obligation.inputs, ctors))
        }
        // The facts that have nothing to do with the goal may be what used up
        // the steps. A proof without them is one (D-3034).
        "unknown" if proved_by_less(asked, query) => Outcome::Proved,
        "timeout" if proved_by_fewer_cases(asked, query) => Outcome::Proved,
        "unknown" => Outcome::Unknown("the solver reached its limit".to_owned()),
        "timeout" => Outcome::Unknown(format!(
            "the solver did not finish in {TIME_LIMIT} seconds, which a busy machine can cause: run \
             `cheby verify` again when it does less"
        )),
        other => Outcome::Unknown(format!("the solver answered `{}`", other.escape_debug())),
    }
}

/// What `answer` says of a contract, where `before` is the query of what was
/// known without it. Only one that is shown to be impossible is an error, and
/// only where a run is known to get so far (D-3060, D-3061).
fn can_hold(asked: Asked<'_>, answer: &str, before: Option<&str>) -> Outcome {
    match answer {
        "sat" => Outcome::Proved,
        "unsat" => {
            let Some(before) = before else {
                return Outcome::Rule;
            };
            let output = self::answer(asked, before).unwrap_or_default();
            match output.lines().next().map(str::trim) {
                Some("sat") => Outcome::Rule,
                // No run gets there, so no contract is to blame.
                Some("unsat") => Outcome::Proved,
                _ => Outcome::Undecided,
            }
        }
        _ => Outcome::Undecided,
    }
}

/// Whether a value of `model` holds one that only the solver has (D-3030).
fn holds_extra(model: &str) -> bool {
    pairs(model).values().any(Sexp::holds_extra)
}

/// The values of `model` without those that only the solver has, when they
/// break the goal of `query` as well: `model` itself otherwise. The elements of
/// lists that are none leave them, and when the goal needs an element, a value
/// of the model stands there. The solver judges both, so neither is a guess.
fn without_extra(asked: Asked<'_>, query: &str, model: &str) -> String {
    let mut found: Vec<(String, Sexp)> = pairs(model).into_iter().collect();
    // The order of the hash map would change the query's text.
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let fewer: Vec<(String, Sexp)> = found
        .iter()
        .map(|(name, value)| (name.clone(), value.without_extra()))
        .collect();
    let one = found
        .iter()
        .find_map(|(_, lacks)| fewer.iter().find_map(|(_, value)| value.stand_in(lacks)));
    let other = one.map(|one| {
        found
            .iter()
            .map(|(name, value)| (name.clone(), value.replace_extra(&one)))
            .collect::<Vec<_>>()
    });
    for values in std::iter::once(fewer).chain(other) {
        let mut equations = String::new();
        for (name, value) in values {
            if let Some(value) = value.restate() {
                let _ = writeln!(equations, "(assert (= {} {value}))", smt::sym(&name));
            }
        }
        let fixed = query.replacen("(check-sat)\n", &format!("{equations}(check-sat)\n"), 1);
        if let Ok(output) = answer(asked, &fixed)
            && let Some(values) = output.strip_prefix("sat")
            && !holds_extra(values)
        {
            return values.trim_start().to_owned();
        }
    }
    model.to_owned()
}

/// Whether the solver says that `query` has no model.
fn has_none(asked: Asked<'_>, query: &str) -> bool {
    answer(asked, query).is_ok_and(|output| output.lines().next().map(str::trim) == Some("unsat"))
}

/// Whether the cases of the quantifiers and the recursive functions of
/// `query` that its lists and its calls name prove it (D-3085). It comes
/// first, since it takes a few thousand steps where the query itself may take
/// all of its own, and its limit is a tenth of theirs.
fn proved_by_cases(asked: Asked<'_>, query: &str) -> bool {
    ground::stated(query).is_some_and(|cases| has_none(asked, &cases))
}

/// Whether the facts of `query` that its goal reaches prove it, where all of
/// them did not within the limit.
fn proved_by_less(asked: Asked<'_>, query: &str) -> bool {
    relevant::reduced(query)
        .is_some_and(|less| proved_by_cases(asked, &less) || has_none(asked, &less))
}

/// As [`proved_by_less`], where the solver ran into the time guard: only the
/// question without quantifiers, since the other may take as long again.
fn proved_by_fewer_cases(asked: Asked<'_>, query: &str) -> bool {
    relevant::reduced(query).is_some_and(|less| proved_by_cases(asked, &less))
}

/// What the solver prints for `query`: its limit is a count of steps, so an
/// earlier answer is the one it would give again (D-2348, D-2354). An answer
/// that ends on the time guard is none (D-2879).
fn answer(asked: Asked<'_>, query: &str) -> Result<String, String> {
    if asked.reads
        && let Some(found) = asked.cache.solver_answer(asked.id, query)
    {
        return Ok(found);
    }
    let output = solve(asked.z3, query)?;
    let first = output.lines().next().unwrap_or_default().trim();
    if asked.writes && matches!(first, "sat" | "unsat" | "unknown") {
        asked.cache.keep_solver_answer(asked.id, query, &output);
    }
    Ok(output)
}

/// The seconds after which Z3 stops a query whatever its steps. Every
/// procedure the queries let Z3 use counts its steps (D-2879), so a query ends
/// before this guard unless the machine is too busy to give it the time or the
/// solver is at fault (D-3075). Its answer is never a proof.
const TIME_LIMIT: u32 = 60;

/// Runs the solver on `query` and returns what it printed.
fn solve(z3: &Path, query: &str) -> Result<String, String> {
    let mut child = Command::new(z3)
        .args(["-smt2", "-in", &format!("-T:{TIME_LIMIT}")])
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
/// Whether every run with the values of `model`, the inputs and the
/// arguments of the closures around the check, reaches the check and fails
/// it: `confirm` with those values is unsatisfiable. A value that cannot be
/// restated, such as a function's, stays free (D-2852).
fn confirmed(asked: Asked<'_>, confirm: &str, model: &str) -> bool {
    let mut query = confirm.to_owned();
    let mut found: Vec<(String, Sexp)> = pairs(model).into_iter().collect();
    // The order of the hash map would change the query's text.
    found.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, value) in found {
        if let Some(value) = value.restate() {
            let _ = writeln!(query, "(assert (= {} {value}))", smt::sym(&name));
        }
    }
    query.push_str("(check-sat)\n");
    answer(asked, &query).is_ok_and(|output| output.trim() == "unsat")
}

/// The pairs of a `get-value` answer, by the name of each constant.
fn pairs(text: &str) -> FxHashMap<String, Sexp> {
    let mut found = FxHashMap::default();
    if let Some(Sexp::List(pairs)) = smt::parse(text).into_iter().next() {
        for pair in pairs {
            if let Sexp::List(mut pair) = pair
                && pair.len() == 2
                && let Some(value) = pair.pop()
                && let Some(Sexp::Atom(name)) = pair.pop()
            {
                found.insert(name, value);
            }
        }
    }
    found
}

/// The values of `inputs` in the model `text` that `get-value` printed.
fn values(text: &str, inputs: &[Input], ctors: &FxHashMap<String, CtorView>) -> Vec<Value> {
    let found = pairs(text);
    inputs
        .iter()
        .map(|input| {
            let value = found
                .get(input.smt.trim_matches('|'))
                .filter(|_| input.written);
            Value {
                name: input.name.clone(),
                shown: value.and_then(|v| literal(v, ctors, false)),
                portable: value.and_then(|v| literal(v, ctors, true)),
            }
        })
        .collect()
}

/// `value` as a Cheby literal, or `None` when Cheby cannot write it.
/// The Cheby literal of `value`. A `portable` one is one that every target
/// accepts, which an integer past JS's safe range is not (D-2850).
pub(crate) fn literal(
    value: &Sexp,
    ctors: &FxHashMap<String, CtorView>,
    portable: bool,
) -> Option<String> {
    match value {
        Sexp::Str(text) => Some(string_literal(text)),
        Sexp::Atom(atom) => {
            if atom == "true" {
                return Some("True".to_owned());
            }
            if atom == "false" {
                return Some("False".to_owned());
            }
            if let Ok(n) = atom.parse::<i128>() {
                return (!portable || writable(n)).then(|| int_literal(n));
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
                    (!portable || writable(n)).then(|| int_literal(n))
                }
                Sexp::Atom(f) if f == "fp" => float_literal(rest),
                Sexp::Atom(f) if f == "_" => match rest.first().and_then(Sexp::atom) {
                    Some("+zero") => Some("0.0".to_owned()),
                    Some("-zero") => Some("-0.0".to_owned()),
                    _ => None,
                },
                Sexp::Atom(f) if f == "seq.unit" => {
                    let [elem] = rest else { return None };
                    Some(format!("[{}]", literal(elem, ctors, portable)?))
                }
                Sexp::Atom(f) if f == "seq.++" => {
                    let mut elems = Vec::new();
                    for part in rest {
                        let text = literal(part, ctors, portable)?;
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
                        fields.push(literal(part, ctors, portable)?);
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
    values: &[Value],
    ret: Ty,
    program: &Program<'_>,
) -> Option<String> {
    let mut args = Vec::new();
    for value in values {
        args.push(value.portable.clone()?);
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

/// `values` as a report shows them.
pub(crate) fn shown(values: &[Value]) -> String {
    let shown: Vec<String> = values
        .iter()
        .map(|v| match &v.shown {
            Some(value) => format!("{} = {value}", v.name),
            None => format!("{} = a value Cheby cannot write", v.name),
        })
        .collect();
    shown.join(", ")
}

/// The diagnostic of an obligation that is not proved.
pub(crate) fn diagnostic(obligation: &Obligation, outcome: &Outcome) -> Option<Diagnostic> {
    match outcome {
        Outcome::Proved | Outcome::Undecided | Outcome::Skipped => None,
        Outcome::Rule if obligation.kind == Kind::Satisfiable => Some(
            Diagnostic::new(codes::CANNOT_HOLD, &obligation.message)
                .with_primary(obligation.span, &obligation.label)
                .with_note(
                    "everything follows from a contract that cannot hold, so no proof rests on it",
                ),
        ),
        Outcome::Rule => Some(
            Diagnostic::new(codes::VERIFY_RULE, &obligation.message)
                .with_primary(obligation.span, &obligation.label),
        ),
        Outcome::Disproved(values) => {
            let mut d = Diagnostic::new(codes::DISPROVED, &obligation.message)
                .with_primary(obligation.span, &obligation.label);
            if !values.is_empty() {
                d = d.with_note(format!("it fails with {}", shown(values)));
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
