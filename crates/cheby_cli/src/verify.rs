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
//! What is proved goes to `cheby.proofs` ([`lines`], D-2537), which every
//! build reads to leave out the proved checks. `--check` proves everything
//! again with no earlier answer, writes nothing, and exits with 1 when the
//! file would change (D-2571, D-2669). `--mutate` then
//! changes the proved bodies in memory and reports each change that no proof
//! finds ([`mutate`], D-2672).
//!
//! `--std` is the toolchain's own run (D-3043): it proves the pairs of the
//! standard library that this `cheby` embeds, and writes its proof file.

mod definitions;
mod encode;
mod ground;
mod growing;
mod lines;
mod mutate;
mod order;
mod pairs;
mod program;
mod prove;
mod quiet;
mod relevant;
mod smt;
mod solver;
mod sorts;
mod std_models;
mod vacuity;

use std::fmt::Write as _;
use std::process::ExitCode;

use cheby_driver::proofs;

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
    /// `--std DIR`: prove the pairs of std instead, whose proof file is in
    /// `DIR` (D-3043).
    pub(crate) std: Option<std::path::PathBuf>,
}

/// `cheby verify [module_path…] [--check] [--mutate]` (D-2571, D-2709).
pub(crate) fn verify(out: Out, args: &Args) -> ExitCode {
    let _phases = cheby_driver::phases::command("verify");
    if let Some(dir) = &args.std {
        let cache = match open_cache(out) {
            Ok(cache) => cache,
            Err(code) => return code,
        };
        let code = with_solver(out, &cache, args.check, |asked| {
            prove_std(out, dir, asked, args)
        });
        return finish_cache(out, cache, false, code);
    }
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
    // Nothing to prove: every obligation is proved, and no module is left
    // that a line could be of (D-2542, D-2571).
    if plan.modules.is_empty() {
        let none = pairs::Written::default();
        let renew = args.check.then_some(RENEW);
        let code = settle(out, &root, &plan, renew, proofs::Lines::new(), none)
            .map_or_else(|code| code, |_| ExitCode::SUCCESS);
        return finish_cache(out, cache, false, code);
    }
    let code = with_solver(out, &cache, args.check, |asked| {
        prove_plan(out, &root, &plan, asked, args)
    });
    finish_cache(out, cache, false, code)
}

/// Runs `run` with the solver, once that has answered its fixed query. With
/// `check` no earlier answer counts.
fn with_solver(
    out: Out,
    cache: &cheby_driver::Cache,
    check: bool,
    run: impl FnOnce(prove::Asked<'_>) -> ExitCode,
) -> ExitCode {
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
    match ready {
        Ok((found, solver)) => {
            let id = solver_id(&found.path, &solver.version);
            run(prove::Asked {
                z3: &found.path,
                id: &id,
                cache,
                reads: !check,
                writes: true,
            })
        }
        Err(e) => {
            let code = out.error(&e.message);
            if let Some(help) = &e.help {
                out.help(help);
            }
            code
        }
    }
}

/// Proves the pairs of the standard library that this toolchain embeds, and
/// writes their lines to the proof file in `dir` (D-3042, D-3043). A pair that
/// is not proved is no error: it keeps its checks, and the report says why.
fn prove_std(out: Out, dir: &std::path::Path, asked: prove::Asked<'_>, args: &Args) -> ExitCode {
    let input = match cheby_driver::verify_std_input() {
        Ok(input) => input,
        Err(e) => return out.error(e.message()),
    };
    let Some(sources) = input.std_sources() else {
        return out.error("the standard library has no sources");
    };
    let program = program::Program::new(&input, sources);
    let level = encode::Level::First;
    let used = pairs::of_std(&program);
    let on_self = pairs::on_self(&program, &used);
    let mut facts = encode::Facts::new(&program, &[], &on_self);
    let solver = definitions::Solver {
        level,
        asked,
        jobs: jobs(),
    };
    definitions::settle(&program, &mut facts, solver);
    let own = Some(cheby_iface::PackageId::STD);
    let met = pairs::prove_all(&program, &mut facts, used, own, solver);
    let plan = cheby_driver::VerifyPlan::of_std();
    let walk = quiet::Walk::new(&program, &facts, level);
    let none = lines::Found::default();
    let written = match pairs::written(&program, &plan, &input.hasher(), &met, &none, &walk) {
        Ok(written) => written,
        Err(e) => return out.error(e.message()),
    };
    let mut report = format!(
        "verify the standard library at {}: {} pairs proved, {} not proved\n",
        level.name(),
        written.lines.len(),
        written.kept.len()
    );
    kept_text(&mut report, &written.kept);
    let renew = "run `cargo xtask verify-std`, build again and commit the file";
    let settled = if args.mutate && !args.check {
        Ok(false)
    } else {
        let renew = args.check.then_some(renew);
        settle(out, dir, &plan, renew, proofs::Lines::new(), written)
    };
    if settled == Ok(true) {
        let _ = writeln!(
            report,
            "wrote `{}`",
            dir.join(proofs::PROOFS_FILE).display()
        );
    }
    let mut survived = false;
    if args.mutate {
        let run = mutate::Run {
            program: &program,
            facts: &facts,
            solver,
            verified: &[],
            on_self: &on_self,
            pairs: mutate::proved_pairs(&met),
        };
        let found = run.report(&[], "the standard library");
        out.errors(&found.survivors, sources);
        survived = !found.survivors.is_empty();
        report.push_str(&found.text);
    }
    let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), report.as_bytes());
    match settled {
        Err(code) => code,
        Ok(_) if survived => ExitCode::FAILURE,
        Ok(_) => ExitCode::SUCCESS,
    }
}

/// The lines of the report for the pairs that keep their checks.
fn kept_text(report: &mut String, kept: &[String]) {
    for kept in kept {
        let _ = writeln!(report, "left in the builds the checks {kept}");
    }
}

/// How many solvers run at once.
fn jobs() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8)
}

/// Proves the obligations of `plan`'s modules with the solver at `z3` and
/// prints the report: the diagnostics of the obligations that are not
/// proved, then on stdout the summary, the contracts that the proofs
/// assumed (D-2349), the functions of std that the strict level assumes not
/// to overflow (D-2544), and a `test` block for each counterexample that
/// Cheby can write (D-2547).
#[expect(clippy::too_many_lines, reason = "the run and its report in one place")]
fn prove_plan(
    out: Out,
    root: &std::path::Path,
    plan: &cheby_driver::VerifyPlan,
    asked: prove::Asked<'_>,
    args: &Args,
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
    for path in &plan.verified {
        match input.local_module(path) {
            Some(module) => modules.push((module, plan.modules.contains(path))),
            None => return out.error(&format!("there is no module `{path}` in this package")),
        }
    }
    let level = match plan.level {
        cheby_driver::VerifyLevel::First => encode::Level::First,
        cheby_driver::VerifyLevel::Strict => {
            encode::Level::Strict(plan.target.unwrap_or(cheby_driver::Target::Native))
        }
    };
    // The facts of every verified module, also when the run proves some of
    // them: a line does not depend on which others were proved with it.
    let verified: Vec<cheby_iface::ModuleId> = modules.iter().map(|&(module, _)| module).collect();
    let used = pairs::used(&program, &modules);
    let on_self = pairs::on_self(&program, &used);
    let mut facts = encode::Facts::new(&program, &verified, &on_self);
    let jobs = jobs();
    let solver = definitions::Solver { level, asked, jobs };
    definitions::settle(&program, &mut facts, solver);
    let own = verified
        .first()
        .and_then(|&module| input.modules().get(module))
        .map(|info| info.package);
    let mut met = pairs::prove_all(&program, &mut facts, used, own, solver);
    let facts = facts;
    let mut obligations = Vec::new();
    let mut views = rustc_hash::FxHashMap::default();
    let mut functions = Vec::new();
    let mut unchecked = std::collections::BTreeSet::new();
    for &(module, _) in modules.iter().filter(|(_, selected)| *selected) {
        for f in program
            .module_fns(module)
            .into_iter()
            .chain(program.module_checks(module))
        {
            let mut stated = encode::obligations(&program, &facts, level, f, false);
            let own = std::mem::take(&mut stated.obligations);
            views.extend(std::mem::take(&mut stated.views));
            unchecked.extend(std::mem::take(&mut stated.unchecked));
            functions.push((f, stated, own.len()));
            obligations.extend(own);
        }
    }
    let mut outcomes = prove::run(asked, &obligations, &views, jobs);
    vacuity::settle(&obligations, &mut outcomes);
    let leans = functions
        .iter()
        .map(|(f, stated, _)| (f.def, stated.leans.clone()))
        .collect();
    // A clause that is true once it has a value, but whose evaluation may
    // panic, does not count as proved (D-2963).
    let unsafe_checks: Vec<(cheby_iface::DefId, encode::Inside)> = obligations
        .iter()
        .zip(&outcomes)
        .filter(|(_, outcome)| !outcome.stands())
        .flat_map(|(o, _)| o.inside.iter().map(|&inside| (o.function, inside)))
        .collect();
    for (obligation, outcome) in obligations.iter().zip(outcomes.iter_mut()) {
        if *outcome == prove::Outcome::Proved
            && let Some(check) = obligation.check
            && unsafe_checks.contains(&(obligation.function, encode::Inside::Check(check)))
        {
            *outcome = prove::Outcome::Skipped;
        }
    }
    let mut found = obligations.iter().zip(&outcomes);
    let proved_functions: Vec<lines::Proved<'_>> = functions
        .into_iter()
        .map(|(f, stated, count)| lines::Proved::new(f, stated, found.by_ref().take(count)))
        .collect();
    let mut hasher = input.hasher();
    let by = Prover {
        program: &program,
        facts: &facts,
        solver,
    };
    let Written {
        lines: new,
        pairs: new_pairs,
        others,
        loud,
    } = match lines_of(&by, plan, &mut hasher, &proved_functions, &met) {
        Ok(found) => found,
        Err(e) => return out.error(e.message()),
    };
    // A definition of another module that does not end is reported here too,
    // since the lines that rest on it are not written.
    for (obligation, outcome) in others {
        if !outcome.stands() {
            obligations.push(obligation);
            outcomes.push(outcome);
        }
    }
    for (pair, found) in &mut met {
        if pair.selected {
            unchecked.append(&mut found.unchecked);
            let own = std::mem::take(&mut found.obligations);
            let (stated, answers): (Vec<_>, Vec<_>) = own.into_iter().unzip();
            obligations.extend(stated);
            outcomes.extend(answers);
        }
    }
    vacuity::settle_promises(&obligations, &mut outcomes, &leans);
    vacuity::settle_calls(&program, &facts, solver, &mut obligations, &mut outcomes);
    let mut open = std::collections::BTreeSet::new();
    let mut diagnostics = Vec::new();
    let mut tests = Vec::new();
    let mut tested = Vec::new();
    let (mut proved, mut disproved, mut unknown) = (0_usize, 0_usize, 0_usize);
    let mut assumed = std::collections::BTreeSet::new();
    for (obligation, outcome) in obligations.iter().zip(&outcomes) {
        match outcome {
            // That a contract can hold is no obligation of the code (D-3061).
            prove::Outcome::Proved if obligation.kind == encode::Kind::Satisfiable => {}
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
            prove::Outcome::Undecided => {
                let of = obligation.vacuity.as_ref().and_then(|v| v.of.clone());
                open.insert(of.unwrap_or_else(|| program.path(obligation.function)));
            }
            prove::Outcome::Skipped => {}
        }
        if !matches!(outcome, prove::Outcome::Rule | prove::Outcome::Skipped) {
            assumed.extend(obligation.assumed.iter().cloned());
        }
        // Each pair with an interface says the same of the interface's clauses.
        if let Some(diagnostic) = prove::diagnostic(obligation, outcome)
            && !diagnostics.contains(&diagnostic)
        {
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
        let names: Vec<String> = assumed.into_iter().collect();
        report.push_str("assumed the contracts of ");
        report.push_str(&names.join(", "));
        report.push('\n');
    }
    if !open.is_empty() {
        let names: Vec<String> = open.iter().map(|name| format!("`{name}`")).collect();
        report.push_str("not known whether the contracts of ");
        report.push_str(&names.join(", "));
        report.push_str(" can hold\n");
    }
    if !unchecked.is_empty() {
        let names: Vec<String> = unchecked.iter().map(|name| format!("`{name}`")).collect();
        report.push_str("assumed that no arithmetic overflows in ");
        report.push_str(&names.join(", "));
        report.push('\n');
    }
    if !loud.is_empty() {
        let names: Vec<String> = loud
            .iter()
            .map(|&def| format!("`{}`", program.path(def)))
            .collect();
        report.push_str("left in the builds each check whose condition may panic in ");
        report.push_str(&names.join(", "));
        report.push('\n');
    }
    if !new_pairs.of_std.is_empty() {
        report.push_str("relied on the proofs of the standard library for ");
        report.push_str(&new_pairs.of_std.join(", "));
        report.push('\n');
    }
    kept_text(&mut report, &new_pairs.kept);
    let settled = if args.mutate && !args.check {
        Ok(false)
    } else {
        settle(out, root, plan, args.check.then_some(RENEW), new, new_pairs)
    };
    if settled == Ok(true) {
        let kept = root.join(proofs::PROOFS_FILE).exists();
        let done = if kept { "wrote" } else { "removed" };
        let _ = writeln!(report, "{done} `{}`", proofs::PROOFS_FILE);
    }
    for test in &tests {
        report.push_str("a test that fails the same way:\n");
        report.push_str(test);
    }
    let mut survived = false;
    if args.mutate {
        let wrong = mutate::unproved(&obligations, &outcomes);
        let proved: Vec<&cheby_types::thir::FnDef> = proved_functions
            .iter()
            .map(|p| p.f)
            .filter(|f| f.check_of.is_none() && !wrong.contains(&f.def))
            .collect();
        let run = mutate::Run {
            program: &program,
            facts: &facts,
            solver,
            verified: &verified,
            on_self: &on_self,
            pairs: mutate::proved_pairs(&met),
        };
        let found = run.report(&proved, &modules_text(&plan.modules));
        out.errors(&found.survivors, &checked.sources);
        survived = !found.survivors.is_empty();
        report.push_str(&found.text);
    }
    let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), report.as_bytes());
    if disproved == 0 && unknown == 0 && !survived && settled.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// What states and proves the obligations of one more function.
#[derive(Clone, Copy)]
struct Prover<'a, 'p> {
    program: &'a program::Program<'p>,
    facts: &'a encode::Facts,
    solver: definitions::Solver<'a>,
}

/// Obligations with what the solver said of them.
type Answered = Vec<(encode::Obligation, prove::Outcome)>;

impl<'p> Prover<'_, 'p> {
    /// The obligations of `f` of the kinds that `wanted` chooses, and what
    /// is known of `f`.
    fn prove(
        self,
        f: &'p cheby_types::thir::FnDef,
        wanted: fn(encode::Kind) -> bool,
    ) -> (lines::Proved<'p>, Answered) {
        let mut stated = encode::obligations(self.program, self.facts, self.solver.level, f, false);
        stated.obligations.retain(|o| wanted(o.kind));
        let mut outcomes = prove::run(
            self.solver.asked,
            &stated.obligations,
            &stated.views,
            self.solver.jobs,
        );
        vacuity::settle(&stated.obligations, &mut outcomes);
        let obligations = std::mem::take(&mut stated.obligations);
        let proved = lines::Proved::new(f, stated, obligations.iter().zip(&outcomes));
        (proved, obligations.into_iter().zip(outcomes).collect())
    }
}

/// What a run writes, and what it proved besides what it was asked about.
struct Written {
    lines: proofs::Lines,
    pairs: pairs::Written,
    /// The obligations of other modules that the lines rest on.
    others: Answered,
    /// The functions outside the verified modules for which a check stays.
    loud: std::collections::BTreeSet<cheby_iface::DefId>,
}

/// The lines of the functions that a run proved. What they rest on in the
/// verified modules that the run was not asked about is proved here too: that
/// the definitions end ([`lines::other_definitions`]), and that what a
/// condition evaluates does not panic (D-2963).
fn lines_of<'p>(
    by: &Prover<'_, 'p>,
    plan: &cheby_driver::VerifyPlan,
    hasher: &mut proofs::Hasher<'_>,
    proved: &[lines::Proved<'p>],
    met: &[(pairs::Used, pairs::Found)],
) -> Result<Written, cheby_driver::Error> {
    let program = by.program;
    let mut found = lines::Found::default();
    let mut reached = quiet::Walk::new(program, by.facts, by.solver.level);
    for p in proved {
        found.add(p);
        p.walk_all(&mut reached);
    }
    for (pair, found) in met {
        if pair.selected && found.is_own_proof() {
            pair.walk(program, &mut reached);
            reached.lean(&found.leans);
        }
    }
    let mut rest: std::collections::BTreeSet<cheby_iface::DefId> =
        reached.verified.union(&reached.requires).copied().collect();
    for p in proved {
        rest.remove(&p.f.def);
    }
    let mut others = Vec::new();
    for &def in &rest {
        if let Some(f) = program.any_fn(def) {
            let (more, answered) = by.prove(f, |_| true);
            found.add(&more);
            others.extend(answered);
        }
    }
    let mut read = lines::other_definitions(program, plan, hasher, proved)?;
    read.extend(pairs::definitions(program, plan, hasher, met)?);
    for p in proved {
        read.remove(&p.f.def);
    }
    for def in read {
        if rest.insert(def)
            && let Some(f) = program.fn_def(def)
        {
            let (more, answered) = by.prove(f, |kind| {
                matches!(kind, encode::Kind::Termination | encode::Kind::Rule)
            });
            found.add(&more);
            others.extend(answered);
        }
    }
    let lines = lines::lines(program, plan, hasher, proved, &mut found, &reached)?;
    let pairs = pairs::written(program, plan, hasher, met, &found, &reached)?;
    Ok(Written {
        lines,
        pairs,
        others,
        loud: found.loud,
    })
}

/// How a user renews the proof file.
const RENEW: &str = "run `cheby verify` and commit the file";

/// Writes `new` to the proof file, or with `check`, which says how to renew
/// it, only compares them: whether the file changed, or the exit code of an error, which is printed.
fn settle(
    out: Out,
    root: &std::path::Path,
    plan: &cheby_driver::VerifyPlan,
    check: Option<&str>,
    new: proofs::Lines,
    pairs: pairs::Written,
) -> Result<bool, ExitCode> {
    let change = match lines::change(root, plan, new, pairs) {
        Ok(change) => change,
        Err(e) => {
            return Err(out.error(&format!("cannot read `{}`: {e}", proofs::PROOFS_FILE)));
        }
    };
    if !change.changes() {
        return Ok(false);
    }
    if let Some(renew) = check {
        let code = out.error(&change.stale());
        out.help(renew);
        return Err(code);
    }
    if let Err(e) = change.write(root) {
        return Err(out.error(&format!("cannot write `{}`: {e}", proofs::PROOFS_FILE)));
    }
    Ok(true)
}

/// What names the solver at `path` in the cache of its answers: the version
/// it prints, and its file, since `CHEBY_Z3` may name any program.
fn solver_id(path: &std::path::Path, version: &str) -> String {
    let file = std::fs::metadata(path).ok().map_or_else(String::new, |m| {
        let changed = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        format!("{} {changed}", m.len())
    });
    format!("{version} {} {file}", path.display())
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
