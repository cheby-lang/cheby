//! `cheby verify` (§13.14): reads `[verify]`, checks the package, and
//! readies the solver, Z3 from its mirror ([`solver`], D-2540, D-2707).
//!
//! The prover's encoding of obligations is not built yet, so a run that has
//! modules to prove stops with a tool error once the solver has answered
//! its fixed query, and exits with 1. A run with no module to prove has
//! nothing to prove and nothing to change in `cheby.proofs`, and exits with
//! 0. Every other failure, a compile error, a tool error, a solver that
//! cannot be fetched or does not answer, exits with 1 (D-2542, D-2709).

mod solver;

use std::process::ExitCode;

use crate::{Out, finish_cache, open_cache, package_root};

/// The arguments of `cheby verify` (D-2571).
#[derive(Debug, Default)]
pub(crate) struct Args {
    /// The verified modules to prove; all of them when empty.
    pub(crate) modules: Vec<String>,
    /// `--check`: write nothing, and fail when `cheby.proofs` would change.
    pub(crate) check: bool,
    /// `--mutate`: plant faults in proved bodies (D-2672).
    pub(crate) mutate: bool,
}

/// `cheby verify [module_path…] [--check] [--mutate]` (D-2571, D-2709).
pub(crate) fn verify(out: Out, args: &Args) -> ExitCode {
    let _phases = cheby_driver::phases::command("verify");
    let root = match package_root(out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let start = match cheby_driver::verify_plan(&root, &args.modules) {
        Ok(start) => start,
        Err(e) => return out.error(e.message()),
    };
    let target = match &start {
        cheby_driver::VerifyStart::Plan(plan) => plan.target,
        cheby_driver::VerifyStart::ManifestErrors => None,
    };
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    // A proof is about code that compiles, checked for the target whose
    // range bounds its integers at the strict level (D-2542).
    let options = cheby_driver::CheckOptions {
        target,
        deny_warnings: false,
    };
    let checked = match cheby_driver::check_cached(&root, &options, &cache) {
        Ok(checked) => checked,
        Err(e) => {
            let code = out.error(e.message());
            return finish_cache(out, cache, false, code);
        }
    };
    out.diagnostics(&checked);
    if checked.has_errors() {
        return finish_cache(out, cache, false, ExitCode::FAILURE);
    }
    let cheby_driver::VerifyStart::Plan(plan) = start else {
        let code = out.error("`cheby.toml` has an error that the check did not report");
        return finish_cache(out, cache, false, code);
    };
    // Nothing to prove: every obligation is proved, and the proof file
    // keeps every line (D-2542, D-2571).
    if plan.modules.is_empty() {
        return finish_cache(out, cache, false, ExitCode::SUCCESS);
    }
    let releases = std::env::var(crate::self_update::RELEASES_VAR)
        .unwrap_or_else(|_| crate::self_update::DEFAULT_RELEASES.to_owned());
    let dir = cache.solver_dir();
    let mirror = solver::Mirror {
        releases: &releases,
        platform: solver::host_platform(),
        sums: solver::SUMS,
        dir: &dir,
    };
    let named = std::env::var_os(solver::Z3_VAR);
    let ready = solver::locate(named.as_deref(), &mirror)
        .and_then(|found| solver::check(&found).map(|checked| (found, checked)));
    let code = match ready {
        Ok((found, checked)) => out.error(&format!(
            "cannot {} {}: the solver, Z3 {} at `{}`, is ready, but the prover that \
             states the obligations comes later in M6",
            if args.mutate {
                "plant faults in"
            } else if args.check {
                "check the proofs of"
            } else {
                "prove"
            },
            modules_text(&plan.modules),
            checked.version,
            found.path.display()
        )),
        Err(e) => {
            let code = out.error(&e.message);
            if let Some(help) = &e.help {
                out.help(help);
            }
            code
        }
    };
    finish_cache(out, cache, false, code)
}

/// `a`, `a` and `b`, or `a`, `b` and `c`, each in backticks.
fn modules_text(modules: &[String]) -> String {
    let quoted: Vec<String> = modules.iter().map(|module| format!("`{module}`")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}
