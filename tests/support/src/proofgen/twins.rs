//! Foreign functions with a body in Cheby that does the same: the body is what is
//! proved, and on JavaScript the other runs (D-2349).

use std::fmt::Write as _;

use super::{COUNTS, INTS, Module};

pub(super) fn twins(m: &mut Module) {
    let mut kernels = String::new();
    for name in ["left", "right"] {
        let (a, b) = (m.pick(&["1", "2", "-1", "3"]), m.pick(&["0", "1", "-2"]));
        let atom = m.atom("r");
        let clause = match m.source.below(3) {
            0 => format!("r == x * {a} + n + {b}"),
            1 => format!("{atom} || r == x * {a} + n + {b}"),
            _ => atom.clone(),
        };
        let text = format!(
            "@external(js, \"./twins.mjs\", \"{name}\")\n\
             fn {name}(n: Int, x: Int) -> Int\n  ensures r => {clause}\n{{\n  \
             x * {a} + n + {b}\n}}"
        );
        m.function(name, &text, &[COUNTS, INTS]);
        let _ = write!(
            kernels,
            "export function {name}(n, x) {{\n  return x * {a} + n + {b} + 0;\n}}\n"
        );
        m.user(&format!("uses_{name}"), name, &atom);
    }
    m.files.push(("src/twins.mjs".to_owned(), kernels));
}
