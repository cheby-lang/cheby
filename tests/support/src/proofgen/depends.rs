//! A package with contracts and proofs of its own that the generated one depends
//! on.

use std::fmt::Write as _;

use super::{COUNTS, INTS, Module};

pub(super) fn depends(m: &mut Module) {
    let mut rules = String::new();
    for name in ["held", "loose"] {
        let (clauses, atom) = m.split("n", "r");
        let asked = m.atom("x");
        let (end, step) = (local(m, "x"), local(m, "x"));
        let _ = write!(
            rules,
            "\npub fn {name}(n: Int, x: Int) -> Int\n  requires n > 3 || {asked}\n{}{{\n  \
             case n <= 0 {{\n    True => {end}\n    False => {name}(n - 1, {step})\n  }}\n}}\n",
            Module::ensures(&clauses, "  ")
        );
        let (more, given) = (m.small(), m.step("x"));
        let caller = format!("calls_{name}");
        let text = format!(
            "fn {caller}(n: Int, x: Int) -> Int\n  ensures r => {atom}\n{{\n  \
             let r = rules::{name}(n, {given})\n  assert n == {more} || {atom}\n  r\n}}"
        );
        m.function(&caller, &text, &[COUNTS, INTS]);
    }
    m.rules = rules;
}

/// A number made of `x` without the module that the dependency lacks.
fn local(m: &mut Module, x: &str) -> String {
    match m.source.below(4) {
        0 => m.small(),
        1 => format!("{x} + {}", m.small()),
        2 => format!("{x} * {}", m.small()),
        _ => x.to_owned(),
    }
}
