//! `cargo xtask tla`: checks the TLA+ models under `docs/models` with TLC
//! (D-2367, D-2616, D-2617).
//!
//! Each directory of `docs/models` holds a model, one module whose name
//! ends in `MC` with its scenarios, and one `.cfg` file per check. The first
//! line of a `.cfg` file says what TLC must find:
//!
//! - `\* expect: pass`: every invariant and property holds;
//! - `\* expect: violation <Name>`: TLC finds a counterexample to `Name`,
//!   the one property or invariant the file checks. These are the mutations,
//!   which swap an ordering of the code and must break the model, and the
//!   variants that reproduce D-1321's limits.
//!
//! The command fails when an outcome differs from its expectation, so a
//! model that stops catching a mutation fails as surely as one that finds a
//! bug. TLC is `tla2tools.jar` at [`VERSION`], fetched once into `target/tla`
//! and checked against [`SHA256`] before every run; it needs `java` 11 or
//! later, `curl` and `sha256sum` or `shasum`. Each check's output goes to
//! `target/tla/<model>-<check>.log`, and TLC's states to a scratch directory
//! beside it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The pinned release of the TLA+ tools (D-2616). Not 1.8.0, whose files are
/// replaced under the same name (D-3230).
pub(crate) const VERSION: &str = "1.7.4";

/// The SHA-256 of that release's `tla2tools.jar`. The release lists only the
/// SHA-1, `bee4a54f3ee3d4afc347c3240ec2d9e93b075104`, of the same file.
pub(crate) const SHA256: &str = "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88";

/// Where the release is fetched from.
fn url() -> String {
    format!("https://github.com/tlaplus/tlaplus/releases/download/v{VERSION}/tla2tools.jar")
}

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Only the checks whose name, `<model>/<check>`, contains this text
    filter: Option<String>,
    /// TLC's worker threads
    #[arg(long, default_value_t = 2)]
    workers: usize,
    /// List the checks and their expectations, and run nothing
    #[arg(long)]
    list: bool,
    /// A `tla2tools.jar` to use instead of the pinned one, unchecked
    #[arg(long)]
    jar: Option<PathBuf>,
}

/// What a check expects of TLC, or what TLC found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Every invariant and property holds.
    Pass,
    /// A counterexample to the named invariant or property.
    Violation(String),
    /// A counterexample to a temporal property, which TLC does not name.
    Temporal,
    /// Anything else: a parse error, an error of the spec, a crash.
    Error(String),
}

/// One `.cfg` file.
#[derive(Debug)]
struct Check {
    model: String,
    name: String,
    dir: PathBuf,
    module: String,
    cfg: PathBuf,
    expect: Outcome,
    properties: Vec<String>,
}

impl Check {
    fn label(&self) -> String {
        format!("{}/{}", self.model, self.name)
    }
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let checks: Vec<Check> = checks(root)?
        .into_iter()
        .filter(|check| {
            args.filter
                .as_deref()
                .is_none_or(|filter| check.label().contains(filter))
        })
        .collect();
    if checks.is_empty() {
        return Err("no model check matches".to_owned());
    }
    if args.list {
        for check in &checks {
            println!("{:<32} {}", check.label(), describe(&check.expect));
        }
        return Ok(());
    }
    let jar = match &args.jar {
        Some(jar) => jar.clone(),
        None => fetch(root)?,
    };
    let out = root.join("target/tla");
    let mut failed = Vec::new();
    for check in &checks {
        let log = out.join(format!("{}-{}.log", check.model, check.name));
        let started = Instant::now();
        let found = tlc(&jar, check, &out, &log, args.workers)?;
        let seconds = started.elapsed().as_secs();
        let ok = meets(&check.expect, &found, &check.properties);
        println!(
            "{} {:<32} expected {}, found {} ({seconds} s, {})",
            if ok { "ok  " } else { "FAIL" },
            check.label(),
            describe(&check.expect),
            describe(&found),
            log.display()
        );
        if !ok {
            failed.push(check.label());
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("model checks failed: {}", failed.join(", ")))
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Pass => "pass".to_owned(),
        Outcome::Violation(name) => format!("violation {name}"),
        Outcome::Temporal => "violation of a temporal property".to_owned(),
        Outcome::Error(text) => format!("error ({text})"),
    }
}

/// Whether TLC's outcome `found` meets `expect`. TLC does not name the temporal
/// property it found violated, so a check that expects one checks only that
/// property.
fn meets(expect: &Outcome, found: &Outcome, properties: &[String]) -> bool {
    match (expect, found) {
        (Outcome::Pass, Outcome::Pass) => true,
        (Outcome::Violation(want), Outcome::Violation(got)) => want == got,
        (Outcome::Violation(want), Outcome::Temporal) => {
            properties.len() == 1 && properties.first() == Some(want)
        }
        (Outcome::Pass | Outcome::Violation(_) | Outcome::Temporal | Outcome::Error(_), _) => false,
    }
}

/// Every check under `docs/models`, sorted by model and name.
fn checks(root: &Path) -> Result<Vec<Check>, String> {
    let models = root.join("docs/models");
    let mut found = Vec::new();
    for dir in sorted_entries(&models)? {
        if !dir.is_dir() {
            continue;
        }
        let model = file_name(&dir);
        let files = sorted_entries(&dir)?;
        let modules: Vec<String> = files
            .iter()
            .filter_map(|path| file_name(path).strip_suffix(".tla").map(str::to_owned))
            .filter(|name| name.ends_with("MC"))
            .collect();
        let [module] = modules.as_slice() else {
            return Err(format!(
                "{}: needs exactly one module whose name ends in MC",
                dir.display()
            ));
        };
        for cfg in files
            .iter()
            .filter(|path| path.extension().is_some_and(|extension| extension == "cfg"))
        {
            let text =
                std::fs::read_to_string(cfg).map_err(|e| format!("{}: {e}", cfg.display()))?;
            let expect = expectation(&text).map_err(|e| format!("{}: {e}", cfg.display()))?;
            let properties = section(&text, "PROPERTIES");
            if let Outcome::Violation(name) = &expect {
                let invariants = section(&text, "INVARIANTS");
                let alone = matches!(
                    (invariants.as_slice(), properties.as_slice()),
                    ([only], []) | ([], [only]) if only == name
                );
                if !alone {
                    return Err(format!(
                        "{}: a check that expects a violation of {name} checks {name} alone",
                        cfg.display()
                    ));
                }
            }
            found.push(Check {
                model: model.clone(),
                name: file_name(cfg).trim_end_matches(".cfg").to_owned(),
                dir: dir.clone(),
                module: module.clone(),
                cfg: cfg.clone(),
                expect,
                properties,
            });
        }
    }
    Ok(found)
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    entries.sort();
    Ok(entries)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
}

/// The expectation in a `.cfg` file's first line.
fn expectation(text: &str) -> Result<Outcome, String> {
    let first = text.lines().next().unwrap_or_default();
    let Some(rest) = first.strip_prefix("\\* expect:") else {
        return Err(
            "the first line must be \\* expect: pass, or \\* expect: violation <Name>".to_owned(),
        );
    };
    let words: Vec<&str> = rest.split_whitespace().collect();
    match words.as_slice() {
        ["pass"] => Ok(Outcome::Pass),
        ["violation", name] => Ok(Outcome::Violation((*name).to_owned())),
        _ => Err(format!("an expectation it does not know: {}", rest.trim())),
    }
}

/// The names listed under a heading of a `.cfg` file, such as `INVARIANTS`:
/// the indented lines after it, up to the next heading.
fn section(text: &str, heading: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim_start().starts_with("\\*") || line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            inside = line.trim() == heading;
            continue;
        }
        if inside {
            names.extend(line.split_whitespace().map(str::to_owned));
        }
    }
    names
}

/// The pinned `tla2tools.jar` in `target/tla`, fetched if it is missing, and
/// checked against [`SHA256`] either way.
fn fetch(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join("target/tla");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let jar = dir.join(format!("tla2tools-{VERSION}.jar"));
    if !jar.exists() {
        let part = dir.join(format!("tla2tools-{VERSION}.jar.part"));
        println!("fetching {}", url());
        let status = Command::new("curl")
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--output",
            ])
            .arg(&part)
            .arg(url())
            .status()
            .map_err(|e| format!("curl: {e}"))?;
        if !status.success() {
            return Err(format!("curl could not fetch {}", url()));
        }
        let digest = sha256(&part)?;
        if digest != SHA256 {
            std::fs::remove_file(&part).ok();
            return Err(format!(
                "{} has the SHA-256 {digest}, not the pinned {SHA256}",
                url()
            ));
        }
        std::fs::rename(&part, &jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    }
    let digest = sha256(&jar)?;
    if digest != SHA256 {
        return Err(format!(
            "{} has the SHA-256 {digest}, not the pinned {SHA256}; delete it to fetch it again",
            jar.display()
        ));
    }
    Ok(jar)
}

/// The SHA-256 of a file, by `sha256sum` or, on macOS, `shasum -a 256`.
fn sha256(path: &Path) -> Result<String, String> {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .or_else(|_| {
            Command::new("shasum")
                .args(["-a", "256"])
                .arg(path)
                .output()
        })
        .map_err(|e| format!("neither sha256sum nor shasum runs: {e}"))?;
    if !output.status.success() {
        return Err(format!("could not hash {}", path.display()));
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("no hash of {}", path.display()))
}

/// Runs TLC on one check, its output to `log`, and reads the outcome.
fn tlc(
    jar: &Path,
    check: &Check,
    out: &Path,
    log: &Path,
    workers: usize,
) -> Result<Outcome, String> {
    let metadir = out
        .join("states")
        .join(format!("{}-{}", check.model, check.name));
    if metadir.exists() {
        std::fs::remove_dir_all(&metadir).map_err(|e| format!("{}: {e}", metadir.display()))?;
    }
    let file = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = file
        .try_clone()
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let status = Command::new("java")
        .args(["-XX:+UseParallelGC", "-cp"])
        .arg(jar)
        .args([
            "tlc2.TLC",
            "-workers",
            &workers.to_string(),
            "-metadir",
        ])
        .arg(&metadir)
        .arg("-config")
        .arg(&check.cfg)
        .arg(format!("{}.tla", check.module))
        .current_dir(&check.dir)
        .stdout(file)
        .stderr(err)
        .status()
        .map_err(|e| format!("java: {e}"))?;
    let text = std::fs::read_to_string(log).map_err(|e| format!("{}: {e}", log.display()))?;
    std::fs::remove_dir_all(&metadir).ok();
    Ok(outcome(&text, status.success()))
}

/// TLC's outcome, read from its output.
fn outcome(text: &str, success: bool) -> Outcome {
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Error: Invariant ")
            && let Some(name) = rest.strip_suffix(" is violated.")
        {
            return Outcome::Violation(name.to_owned());
        }
        if let Some(rest) = line.strip_prefix("Error: Action property ")
            && let Some(name) = rest.split_whitespace().next()
        {
            return Outcome::Violation(name.to_owned());
        }
        if let Some(rest) = line.strip_prefix("Error: Temporal property ")
            && let Some(name) = rest.strip_suffix(" was violated.")
        {
            return Outcome::Violation(name.to_owned());
        }
        if line.starts_with("Error: Temporal properties were violated") {
            return Outcome::Temporal;
        }
    }
    if success && text.contains("Model checking completed. No error has been found.") {
        return Outcome::Pass;
    }
    let first_error = text
        .lines()
        .find(|line| line.contains("Error"))
        .unwrap_or("TLC failed")
        .trim()
        .to_owned();
    Outcome::Error(first_error)
}

#[cfg(test)]
mod tests {
    use super::{Outcome, expectation, meets, outcome, section};

    #[test]
    fn tla_expectations_are_read_from_the_first_line() {
        assert_eq!(expectation("\\* expect: pass\n"), Ok(Outcome::Pass));
        assert_eq!(
            expectation("\\* expect: violation NoLostWake\nSPECIFICATION Spec\n"),
            Ok(Outcome::Violation("NoLostWake".to_owned()))
        );
        assert!(expectation("SPECIFICATION Spec\n").is_err());
        assert!(expectation("\\* expect: maybe\n").is_err());
    }

    #[test]
    fn tla_sections_list_the_indented_names() {
        let text = "\\* expect: pass\nSPECIFICATION Spec\nINVARIANTS\n    A\n    B\nPROPERTIES\n    C\nCHECK_DEADLOCK FALSE\n";
        assert_eq!(section(text, "INVARIANTS"), ["A", "B"]);
        assert_eq!(section(text, "PROPERTIES"), ["C"]);
    }

    #[test]
    fn tla_outcomes_are_read_from_tlc() {
        assert_eq!(
            outcome("Model checking completed. No error has been found.\n", true),
            Outcome::Pass
        );
        assert_eq!(
            outcome("Error: Invariant NoLostWake is violated.\n", false),
            Outcome::Violation("NoLostWake".to_owned())
        );
        assert_eq!(
            outcome("Error: Action property ReportFinal is violated.\n", false),
            Outcome::Violation("ReportFinal".to_owned())
        );
        assert_eq!(
            outcome("Error: Temporal property Progress was violated.\n", false),
            Outcome::Violation("Progress".to_owned())
        );
        assert_eq!(
            outcome("Error: Temporal properties were violated.\n", false),
            Outcome::Temporal
        );
        assert!(matches!(
            outcome("Error: Parsing or semantic analysis failed.\n", false),
            Outcome::Error(_)
        ));
    }

    #[test]
    fn tla_a_temporal_violation_meets_only_a_check_of_that_property_alone() {
        let one = ["Progress".to_owned()];
        let two = ["Progress".to_owned(), "WakeRuns".to_owned()];
        let want = Outcome::Violation("Progress".to_owned());
        assert!(meets(&want, &Outcome::Temporal, &one));
        assert!(!meets(&want, &Outcome::Temporal, &two));
        assert!(!meets(&Outcome::Pass, &Outcome::Temporal, &one));
        assert!(!meets(&want, &Outcome::Pass, &one));
    }
}
