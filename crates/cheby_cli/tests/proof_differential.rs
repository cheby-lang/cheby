//! The proofs of `cheby verify` change nothing that a program does (D-3077).
//!
//! A proof leaves a check out of every build, so a wrong one shows as a program
//! that does something else with its `cheby.proofs` than without it. This test
//! generates packages with contracts from a seed
//! (`cheby_test_support::proofgen`), proves each, and runs every function of it
//! for every value of a grid with the proof file and without it, natively and on
//! the JavaScript host. Then it changes one number of each module and runs it
//! with the lines from before the change, whose hashes must keep the checks that
//! the change concerns. Any difference fails.
//!
//! A plain run takes a few packages from fixed seeds. These variables make a
//! longer one, which the nightly workflow does:
//!
//! - `CHEBY_PROOF_SECONDS`: how long to go on.
//! - `CHEBY_PROOF_SEED`: the first seed, for that or to repeat a failure.
//! - `CHEBY_PROOF_CHEBY`: another `cheby` to test. One from before a fix
//!   shows whether the generator finds what the fix closed.
//!
//! A machine without Z3 skips the test; `CI` has it.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{CACHE_ENV, FreshDir, HarnessCache};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::proofgen::{self, Package};
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

/// How many packages a plain run takes.
const PACKAGES: u64 = 4;
/// The fewest lines proved, values printed and panics caught in a package, on
/// average: below them the generator says little, and is extended, never the
/// floor lowered.
const FLOORS: Counts = Counts {
    packages: 1,
    functions: 25,
    lines: 20,
    values: 100,
    panics: 100,
};

/// The packages of a generated one, from its root, those that others depend on
/// first, and the proof file of each.
const PACKAGES_OF_ONE: [&str; 2] = [proofgen::DEPENDENCY, "."];
type Lines = [String; PACKAGES_OF_ONE.len()];

/// What the runs of some packages showed.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    packages: u64,
    functions: u64,
    lines: u64,
    values: u64,
    panics: u64,
}

impl Counts {
    fn add(&mut self, other: Self) {
        for (sum, more) in [
            (&mut self.packages, other.packages),
            (&mut self.functions, other.functions),
            (&mut self.lines, other.lines),
            (&mut self.values, other.values),
            (&mut self.panics, other.panics),
        ] {
            *sum = sum.saturating_add(more);
        }
    }
}

/// What every run of `cheby` shares.
struct Setup {
    cheby: String,
    cache: HarnessCache,
    z3: String,
    js: Option<&'static str>,
}

impl Setup {
    fn run(&self, root: &Path, args: &[&str]) -> RunOutput {
        let mut cmd = Command::new(&self.cheby);
        process::clear_inherited(&mut cmd);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(root)
            .env(CACHE_ENV, self.cache.path())
            .env("CHEBY_Z3", &self.z3);
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    /// Runs the package in `root` with the proof files `lines` and without them,
    /// and gives the output without them, or what the proofs changed.
    fn compare(&self, root: &Path, args: &[&str], lines: &Lines) -> Result<String, String> {
        let files = PACKAGES_OF_ONE.map(|dir| root.join(dir).join("cheby.proofs"));
        for (file, lines) in files.iter().zip(lines) {
            std::fs::write(file, lines).unwrap();
        }
        let with = self.run(root, args);
        for file in &files {
            std::fs::remove_file(file).unwrap();
        }
        let without = self.run(root, args);
        if (with.status, &with.stdout) == (without.status, &without.stdout) {
            return Ok(without.stdout);
        }
        // One value of each function, which starts its line.
        let mut seen = BTreeSet::new();
        let mut changed: Vec<String> = with
            .stdout
            .lines()
            .zip(without.stdout.lines())
            .filter(|(a, b)| a != b && seen.insert(a.split('(').next()))
            .map(|(a, b)| format!("  with:    {a}\n  without: {b}"))
            .collect();
        if changed.is_empty() {
            changed.push(format!(
                "  with:    {:?} {}\n  without: {:?} {}",
                with.status, with.stderr, without.status, without.stderr
            ));
        }
        Err(format!("{}\n{}", args.join(" "), changed.join("\n")))
    }

    /// Checks the package of `seed`.
    fn check(&self, seed: u64) -> Result<Counts, String> {
        let package = proofgen::package(seed);
        let dir = FreshDir::create("proofs-differ").unwrap();
        let root = dir.path();
        package.write(root).unwrap();
        let mut lines = Lines::default();
        let mut report = String::new();
        for (dir, lines) in PACKAGES_OF_ONE.iter().zip(&mut lines) {
            let out = self.run(&root.join(dir), &["verify"]);
            if !out.stdout.starts_with("verify `") {
                let errors = out.stderr.split("\n\n").filter(|e| e.starts_with("error"));
                let errors: Vec<&str> = errors.collect();
                return Err(format!(
                    "no package:\n{}\n{}",
                    out.stdout,
                    errors.join("\n\n")
                ));
            }
            let file = root.join(dir).join("cheby.proofs");
            *lines = std::fs::read_to_string(file).unwrap_or_default();
            report = out.stderr;
        }
        // The release profile lowers a call modulo cons and an inlined one in
        // its own way.
        let native: &[&str] = if seed % 4 == 3 {
            &["run", "--release"]
        } else {
            &["run"]
        };
        let run = self.compare(root, native, &lines);
        let js = self.js.map_or_else(
            || run.clone(),
            |host| self.compare(root, &["run", "--target", "js", "--host", host], &lines),
        );
        if let (Ok(native), Ok(js)) = (&run, &js)
            && native != js
        {
            let ends = std::iter::repeat("(ends here)");
            let mut both = native
                .lines()
                .chain(ends.clone())
                .zip(js.lines().chain(ends));
            let (native, js) = both.find(|(a, b)| a != b).unwrap_or_default();
            return Err(format!(
                "the targets differ:\n  native:  {native}\n  js:      {js}"
            ));
        }
        let edited = self.check_edited(root, &package.edited(seed), &lines);
        let said = run.clone().and_then(|output| unsaid(&output, &report));
        let whys: Vec<&str> = [&run, &js, &edited, &said]
            .into_iter()
            .filter_map(|result| result.as_ref().err().map(String::as_str))
            .collect();
        if !whys.is_empty() {
            return Err(whys.join("\n"));
        }
        let output = run.unwrap_or_default();
        let count = |of: &str, is: bool| {
            let lines = output.lines().filter(|line| line.contains(of) == is);
            u64::try_from(lines.count()).unwrap()
        };
        Ok(Counts {
            packages: 1,
            functions: u64::try_from(package.functions).unwrap(),
            lines: u64::try_from(lines.concat().lines().count()).unwrap(),
            values: count(": PANIC", false),
            panics: count(": PANIC", true),
        })
    }

    /// Runs `edited` with the `lines` proved before the edit.
    fn check_edited(&self, root: &Path, edited: &Package, lines: &Lines) -> Result<String, String> {
        edited.write(root).unwrap();
        let checked = self.run(root, &["check"]);
        if checked.status != Some(0) {
            return Err(format!(
                "the edited package has an error:\n{}",
                checked.stderr
            ));
        }
        self.compare(root, &["run"], lines)
            .map_err(|why| format!("after an edit, with the lines from before: {why}"))
    }
}

/// Finds a function of the family `handles` that gave a function value an
/// argument that breaks its type in `output`, although `report`, the errors of
/// `cheby verify`, does not name it: a value in a handle has no wrapper that a
/// line would leave out, so only the report shows a wrong proof (D-3093).
fn unsaid(output: &str, report: &str) -> Result<String, String> {
    for line in output.lines() {
        if let Some(call) = line.strip_prefix("handles::")
            && line.contains(": PANIC")
            && line.contains("Kept")
            && let Some((name, _)) = call.split_once('(')
            && !report.contains(&format!("`{name}`"))
        {
            return Err(format!("the report says nothing of `{name}`: {line}"));
        }
    }
    Ok(String::new())
}

fn number(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok()?;
    Some(text.parse().unwrap())
}

// @decisions: D-3077, D-3087, D-3096
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn proofs_change_nothing_that_a_program_does() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let js = match JsHost::from_env().unwrap() {
        Ok(host) => Some(host.name()),
        Err(why) => {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            eprintln!("native only: {why}");
            None
        }
    };
    let setup = Setup {
        cheby: std::env::var("CHEBY_PROOF_CHEBY").unwrap_or_else(|_| CHEBY.to_owned()),
        cache: HarnessCache::create("proofs-differ").unwrap(),
        z3,
        js,
    };
    let start = Instant::now();
    let first = number("CHEBY_PROOF_SEED").unwrap_or(1);
    let seconds = number("CHEBY_PROOF_SECONDS").map(Duration::from_secs);
    let next = AtomicU64::new(0);
    let all = Mutex::new((Counts::default(), Vec::new()));
    let work = || {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            if seconds.map_or(at >= PACKAGES, |s| start.elapsed() >= s) {
                return;
            }
            let seed = first.wrapping_add(at);
            let result = setup.check(seed);
            let mut all = all.lock().unwrap();
            match result {
                Ok(counts) => all.0.add(counts),
                Err(why) => {
                    let after = start.elapsed().as_secs();
                    let failure = format!("seed {seed}, after {after} s: {why}");
                    eprintln!("{failure}");
                    all.1.push(failure);
                }
            }
        }
    };
    // Each `cheby` has threads of its own.
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let workers = if seconds.is_some() {
        (cpus / 4).max(1)
    } else {
        2
    };
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(work);
        }
    });
    let (counts, failures) = all.into_inner().unwrap();
    println!("{counts:?} in {} s", start.elapsed().as_secs());
    assert!(
        failures.is_empty(),
        "{} packages differ; repeat one with CHEBY_PROOF_SEED:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    for (what, got, least) in [
        ("functions", counts.functions, FLOORS.functions),
        ("lines", counts.lines, FLOORS.lines),
        ("values", counts.values, FLOORS.values),
        ("panics", counts.panics, FLOORS.panics),
    ] {
        assert!(
            got >= least.saturating_mul(counts.packages),
            "{got} {what} in {} packages",
            counts.packages
        );
    }
}
