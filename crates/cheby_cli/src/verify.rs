//! `cheby verify` (§13.14): reads `[verify]`, checks the package, and
//! readies the solver, Z3 from its mirror ([`solver`], D-2540, D-2707).
//!
//! Once the solver has answered its fixed query, the prover states the
//! obligations of every function of the verified modules ([`encode`]) and
//! asks the solver about each ([`prove`]). The run exits with 0 when every
//! obligation is proved, and with 1 for one that is disproved or not proved
//! within the limit, as for a compile error, a tool error or a solver that
//! cannot be fetched or does not answer (D-2542, D-2841). A run with no
//! module to prove has nothing to prove and exits with 0.
//!
//! `cheby.proofs`, `--check` and `--mutate` come with later packages of
//! M6, and the two options are tool errors until then (D-2842).

mod encode;
mod program;
mod prove;
mod smt;
mod solver;
mod sorts;
mod std_models;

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
        Ok(_) if args.mutate || args.check => out.error(&format!(
            "cannot {} {}: `{}` comes later in M6, with `cheby.proofs` (D-2842)",
            if args.mutate {
                "plant faults in"
            } else {
                "check the proofs of"
            },
            modules_text(&plan.modules),
            if args.mutate { "--mutate" } else { "--check" },
        )),
        Ok((found, _)) => prove_plan(out, &root, &plan, &found.path),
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

/// Proves the obligations of `plan`'s modules with the solver at `z3` and
/// prints the report: the diagnostics of the obligations that are not
/// proved, then on stdout the summary, the contracts that the proofs
/// assumed (D-2349) and a `test` block for each counterexample that Cheby
/// can write (D-2547).
#[expect(clippy::too_many_lines, reason = "the run and its report in one place")]
fn prove_plan(
    out: Out,
    root: &std::path::Path,
    plan: &cheby_driver::VerifyPlan,
    z3: &std::path::Path,
) -> ExitCode {
    let (checked, input) = match cheby_driver::verify_input(root, plan.target) {
        Ok(found) => found,
        Err(e) => return out.error(e.message()),
    };
    let Some(input) = input else {
        out.diagnostics(&checked);
        return ExitCode::FAILURE;
    };
    let program = program::Program::new(&input, &checked.sources);
    let mut modules = Vec::new();
    for path in &plan.modules {
        match input.local_module(path) {
            Some(module) => modules.push(module),
            None => return out.error(&format!("there is no module `{path}` in this package")),
        }
    }
    let level = match plan.level {
        cheby_driver::VerifyLevel::First => encode::Level::First,
        cheby_driver::VerifyLevel::Strict => {
            encode::Level::Strict(plan.target.unwrap_or(cheby_driver::Target::Native))
        }
    };
    let facts = encode::Facts::new(&program, &modules);
    let mut obligations = Vec::new();
    let mut views = rustc_hash::FxHashMap::default();
    for &module in &modules {
        for f in program
            .module_fns(module)
            .into_iter()
            .chain(program.module_checks(module))
        {
            let (found, found_views) = encode::obligations(&program, &facts, level, f);
            obligations.extend(found);
            views.extend(found_views);
        }
    }
    let jobs = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8);
    let mut outcomes = prove::run(z3, &obligations, &views, jobs);
    // A function whose precondition cannot hold has nothing of its body
    // proved: every obligation would hold (D-2671).
    let vacuous: Vec<cheby_iface::DefId> = obligations
        .iter()
        .zip(&outcomes)
        .filter(|(o, outcome)| {
            o.kind == encode::Kind::Satisfiable && **outcome == prove::Outcome::Rule
        })
        .map(|(o, _)| o.function)
        .collect();
    for (obligation, outcome) in obligations.iter().zip(outcomes.iter_mut()) {
        if vacuous.contains(&obligation.function) && obligation.kind != encode::Kind::Satisfiable {
            *outcome = prove::Outcome::Skipped;
        }
    }
    let mut diagnostics = Vec::new();
    let mut tests = Vec::new();
    let mut tested = Vec::new();
    let (mut proved, mut disproved, mut unknown) = (0_usize, 0_usize, 0_usize);
    let mut assumed = std::collections::BTreeSet::new();
    for (obligation, outcome) in obligations.iter().zip(&outcomes) {
        match outcome {
            prove::Outcome::Proved => proved = proved.saturating_add(1),
            prove::Outcome::Disproved(values) => {
                disproved = disproved.saturating_add(1);
                if obligation.testable
                    && let Some(sig) = program.fn_sig(obligation.function)
                    && let Some(test) = prove::test_block(
                        program.short_name(obligation.function),
                        values,
                        sig.ret,
                        &program,
                    )
                    && !tested.contains(&obligation.function)
                {
                    tested.push(obligation.function);
                    tests.push(test);
                }
            }
            prove::Outcome::Unknown(_) | prove::Outcome::Rule => {
                unknown = unknown.saturating_add(1);
            }
            prove::Outcome::Skipped => {}
        }
        if !matches!(outcome, prove::Outcome::Rule | prove::Outcome::Skipped) {
            assumed.extend(obligation.assumed.iter().cloned());
        }
        if let Some(diagnostic) = prove::diagnostic(obligation, outcome) {
            diagnostics.push(diagnostic);
        }
    }
    out.errors(&diagnostics, &checked.sources);
    let mut report = format!(
        "verify {} at {}: {proved} proved, {disproved} disproved, {unknown} not proved\n",
        modules_text(&plan.modules),
        level.name()
    );
    if !assumed.is_empty() {
        let names: Vec<String> = assumed.iter().map(|name| format!("`{name}`")).collect();
        report.push_str("assumed the contracts of ");
        report.push_str(&names.join(", "));
        report.push('\n');
    }
    for test in &tests {
        report.push_str("a test that fails the same way:\n");
        report.push_str(test);
    }
    let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), report.as_bytes());
    if disproved == 0 && unknown == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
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
