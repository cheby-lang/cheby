//! Which constants depend on the order of a `Map` or a `Set` (D-3005).
//!
//! That order changes with a seed of the process (D-093). The compiler
//! computes a constant in a process of its own, so a constant made from the
//! keys of a map holds them in one order, and the same call in the program
//! gives another. The prover's logic takes equal calls for equal values,
//! which holds within a run and not between the two. So the value of such a
//! constant is unknown to it.

use std::collections::BTreeSet;

use cheby_iface::{DefId, Ty, TyKind, builtin};
use cheby_types::thir::{Body, ExprKind, InterpPart};

use super::encode;
use super::program::Program;
use super::sorts::subst;

/// The functions of `std::map` and `std::set` whose result depends on the
/// order. The others that do so call one of these.
const ORDERED: [&str; 10] = [
    "std::map::keys",
    "std::map::values",
    "std::map::to_list",
    "std::map::fold",
    "std::map::try_fold",
    "std::map::find",
    "std::set::to_list",
    "std::set::fold",
    "std::set::try_fold",
    "std::set::find",
];

/// Those that call one of [`ORDERED`] and give the same result for every
/// order: each looks at every entry by itself.
const ANY_ORDER: [&str; 16] = [
    "std::map::merge",
    "std::map::each",
    "std::map::any",
    "std::map::all",
    "std::map::count",
    "std::map::filter",
    "std::map::map_values",
    "std::set::each",
    "std::set::any",
    "std::set::all",
    "std::set::count",
    "std::set::filter",
    "std::set::union",
    "std::set::intersection",
    "std::set::difference",
    "std::set::is_subset",
];

/// Whether evaluating `body`, a constant's, may reach a function whose result
/// depends on the order of a `Map` or a `Set`: through the functions it
/// calls, those it hands on as values or in packages, and the constants it
/// reads.
pub(crate) fn depends(program: &Program<'_>, body: &Body) -> bool {
    let mut seen: BTreeSet<DefId> = BTreeSet::new();
    let mut work = vec![body];
    while let Some(body) = work.pop() {
        for expr in &body.exprs {
            if prints_order(program, body, &expr.kind) {
                return true;
            }
            let mut reached = encode::reached(&expr.kind);
            if let ExprKind::ConstRef { def } = &expr.kind {
                reached.push(*def);
            }
            for def in reached {
                if !seen.insert(def) {
                    continue;
                }
                if !program.is_std(def) {
                    // A body that is not here may do anything.
                    let Some(body) = body_of(program, def) else {
                        return true;
                    };
                    work.push(body);
                    continue;
                }
                let path = program.path(def);
                if ORDERED.contains(&path.as_str()) {
                    return true;
                }
                if !ANY_ORDER.contains(&path.as_str()) {
                    work.extend(body_of(program, def));
                }
            }
        }
    }
    false
}

/// Whether `kind` writes the entries of a `Map` or a `Set` with debug
/// printing, which gives them in their order (D-3058).
fn prints_order(program: &Program<'_>, body: &Body, kind: &ExprKind) -> bool {
    let ExprKind::Interpolate { parts } = kind else {
        return false;
    };
    parts.iter().any(|part| match part {
        InterpPart::Value {
            expr, debug: true, ..
        } => body
            .expr(*expr)
            .is_none_or(|e| holds_order(program, e.ty, &mut Vec::new())),
        InterpPart::Value { .. } | InterpPart::Text(_) => false,
    })
}

/// Whether a value of `ty` may hold a `Map` or a `Set`. A type parameter may
/// stand for one, and a `dyn` value may hold one.
fn holds_order(program: &Program<'_>, ty: Ty, seen: &mut Vec<Ty>) -> bool {
    match program.kind(ty) {
        TyKind::Param(_) | TyKind::Dyn { .. } => true,
        TyKind::Tuple(elems) => elems.iter().any(|&e| holds_order(program, e, seen)),
        TyKind::Named { def, args } => {
            if *def == builtin::MAP || *def == builtin::SET {
                return true;
            }
            if seen.contains(&ty) {
                return false;
            }
            seen.push(ty);
            args.iter().any(|&a| holds_order(program, a, seen))
                || program.ctors(*def).into_iter().any(|ctor| {
                    encode::field_tys(program, ctor)
                        .into_iter()
                        .any(|t| holds_order(program, subst(program, t, args), seen))
                })
        }
        // A function is written as `<fn>`.
        TyKind::Fn { .. } | TyKind::Never | TyKind::Error => false,
    }
}

/// The body of the function or the constant `def`.
fn body_of<'a>(program: &Program<'a>, def: DefId) -> Option<&'a Body> {
    if let Some(f) = program.fn_def(def) {
        return f.body.as_ref();
    }
    let consts = &program.input.bodies(def.module)?.consts;
    consts.iter().find(|c| c.def == def).map(|c| &c.body)
}

#[cfg(test)]
mod tests {
    use super::{ANY_ORDER, ORDERED};

    /// The kernels of the two modules whose result is the same in any order.
    const PLAIN: [&str; 18] = [
        "std::map::new",
        "std::map::from_list",
        "std::map::size",
        "std::map::is_empty",
        "std::map::get",
        "std::map::has_key",
        "std::map::insert",
        "std::map::remove",
        "std::map::pop",
        "std::map::upsert",
        "std::set::new",
        "std::set::from_list",
        "std::set::size",
        "std::set::is_empty",
        "std::set::contains",
        "std::set::insert",
        "std::set::remove",
        "std::set::sys_get",
    ];

    /// The functions of a module of std, each with whether it is a kernel.
    fn functions(module: &str) -> Vec<(String, bool)> {
        let path = format!("{}/../../std/{module}.cheby", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut out = Vec::new();
        let mut kernel = false;
        for line in text.lines() {
            if line.starts_with("@external(") {
                kernel = true;
            }
            let line = line.strip_prefix("pub ").unwrap_or(line);
            let line = line.strip_prefix("priv ").unwrap_or(line);
            let Some(rest) = line.strip_prefix("fn ") else {
                continue;
            };
            let name = rest.split(['<', '(']).next().unwrap_or_default();
            out.push((format!("std::{module}::{name}"), kernel));
            kernel = false;
        }
        out
    }

    /// The two lists name functions that exist, and a new kernel of a map or
    /// a set must be put in one or in `PLAIN`. What is written in Cheby is
    /// read instead.
    // @decisions: D-3005
    #[test]
    fn every_kernel_is_known_to_have_an_order_or_none() {
        let all: Vec<(String, bool)> = ["map", "set"].into_iter().flat_map(functions).collect();
        for name in ORDERED.iter().chain(&ANY_ORDER).chain(&PLAIN) {
            assert!(all.iter().any(|(f, _)| f == name), "std has no `{name}`");
        }
        for (name, _) in all.iter().filter(|(_, kernel)| *kernel) {
            assert!(
                ORDERED.contains(&name.as_str()) || PLAIN.contains(&name.as_str()),
                "whether the result of `{name}` depends on the order is not said"
            );
        }
    }
}
