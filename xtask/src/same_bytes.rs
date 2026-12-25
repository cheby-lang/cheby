//! `cargo xtask same-bytes DIR` (D-3246, docs/plan/testing.md §6): an
//! executable is the same bytes whichever host built it (D-2491).
//!
//! `DIR` is the directory that the `@cross` trials of the conformance harness
//! fill (`CHEBY_CROSS_BUILD`), merged from every host's. It holds the hashes
//! of the parts of each example's executable, in debug and in release
//! ([`cheby_test_support::cross::parts`]). For each platform the lists of
//! every host are compared with those of the first, and a difference is
//! printed with the example, the two hosts and the first part that differs.
//! For one executable of each pair every part that differs follows, with the
//! names in a PDB as each host wrote them (D-3270).
//!
//! The command counts what it compared: each of the 25 pairs of host and
//! platform takes part or is named. A pair that is missing is a failure, so it
//! never passes for an equal one.

use std::path::PathBuf;

use cheby_driver::Platform;
use cheby_test_support::cross::Exchange;
use cheby_test_support::cross::parts::{self, Part};
use cheby_test_support::example;
use cheby_test_support::ui::release_trial_name;

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    /// The directory that the hosts' `@cross` trials wrote
    dir: PathBuf,
}

/// What the comparison found.
#[derive(Debug, Default)]
struct Report {
    /// The pairs that took part.
    compared: usize,
    /// The executables, each on two hosts, that are the same bytes.
    same: usize,
    failures: Vec<String>,
    /// All that differs in one executable of each pair that has one.
    details: Vec<Detail>,
}

/// All that differs in an executable of `host` for `platform`.
#[derive(Debug)]
struct Detail {
    platform: Platform,
    host: Platform,
    title: String,
    differences: Vec<String>,
}

/// The most lines of a [`Detail`] that are printed.
const MAX_LINES: usize = 60;

pub(crate) fn run(root: &std::path::Path, args: &Args) -> Result<(), String> {
    let names: Vec<String> = example::all(root)?
        .iter()
        .filter(|ex| ex.runs_from_elsewhere())
        .flat_map(|ex| [ex.name.clone(), release_trial_name(&ex.name)])
        .collect();
    let dir = std::path::absolute(&args.dir).map_err(|e| format!("{}: {e}", args.dir.display()))?;
    let report = compare(&Exchange::new(dir)?, &names)?;
    println!("### Same bytes from every host (D-2491)\n");
    for line in &report.failures {
        println!("- FAIL {line}");
    }
    for detail in &report.details {
        println!("\n{}:\n", detail.title);
        for line in detail.differences.iter().take(MAX_LINES) {
            println!("- {line}");
        }
        let more = detail.differences.len().saturating_sub(MAX_LINES);
        if more > 0 {
            println!("- and {more} more");
        }
    }
    if !report.details.is_empty() {
        println!();
    }
    let pairs = Platform::ALL.len().saturating_mul(Platform::ALL.len());
    println!(
        "- {} of {pairs} pairs of host and platform compared, {} executables each; \
         {} comparisons found the same bytes",
        report.compared,
        names.len(),
        report.same
    );
    match report.failures.len() {
        0 => Ok(()),
        n => Err(format!("{n} failures: executables differ or are missing")),
    }
}

/// Compares what the hosts handed over in `exchange` under `names`.
fn compare(exchange: &Exchange, names: &[String]) -> Result<Report, String> {
    let mut report = Report::default();
    for platform in Platform::ALL {
        let (hosts, missing): (Vec<Platform>, Vec<Platform>) = Platform::ALL
            .into_iter()
            .partition(|host| exchange.has(host.name(), platform.name()));
        for host in missing {
            report.failures.push(format!(
                "{platform} from {host}: the host handed over nothing"
            ));
        }
        if let [host] = hosts.as_slice() {
            report.failures.push(format!(
                "{platform} from {host}: no other host has executables to compare with"
            ));
            continue;
        }
        report.compared = report.compared.saturating_add(hosts.len());
        for name in names {
            compare_one(exchange, platform, &hosts, name, &mut report)?;
        }
    }
    Ok(report)
}

/// Compares the executables of `name` for `platform` that `hosts` built.
fn compare_one(
    exchange: &Exchange,
    platform: Platform,
    hosts: &[Platform],
    name: &str,
    report: &mut Report,
) -> Result<(), String> {
    let mut first: Option<(Platform, Vec<Part>)> = None;
    for &host in hosts {
        let Some(parts) = exchange.parts(host.name(), platform.name(), name)? else {
            report.failures.push(format!(
                "{platform}: {name} from {host} is missing: its build failed or did not run"
            ));
            continue;
        };
        match &first {
            None => first = Some((host, parts)),
            Some((other, expected)) => match parts::difference(expected, &parts) {
                None => report.same = report.same.saturating_add(1),
                Some(part) => {
                    let said = format!("{platform}: {name} from {other} and from {host} differ");
                    let seen = |detail: &Detail| detail.platform == platform && detail.host == host;
                    if !report.details.iter().any(seen) {
                        report.details.push(Detail {
                            platform,
                            host,
                            title: format!("{said} in"),
                            differences: parts::differences(expected, &parts),
                        });
                    }
                    report.failures.push(format!("{said} first in {part}"));
                }
            },
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cheby_test_support::cache::FreshDir;

    /// The report on the names `a` and `b`, when each host handed over what
    /// `hash` gives for a host, a platform and a name: the hash of the
    /// executable's one section, or nothing.
    fn report(hash: impl Fn(&str, &str, &str) -> Option<&'static str>) -> Report {
        let scratch = FreshDir::create("cheby-same-bytes").unwrap();
        let names = ["a", "b"];
        for host in Platform::ALL.map(Platform::name) {
            for platform in Platform::ALL.map(Platform::name) {
                for name in names {
                    let Some(hash) = hash(host, platform, name) else {
                        continue;
                    };
                    let dir = scratch.path().join(host).join(platform);
                    std::fs::create_dir_all(&dir).unwrap();
                    let text = format!("{hash}{hash} 8 {}\n{hash} 4 .text\n", parts::WHOLE);
                    std::fs::write(dir.join(format!("{name}.parts")), text).unwrap();
                }
            }
        }
        let exchange = Exchange::new(scratch.path().to_owned()).unwrap();
        compare(&exchange, &names.map(str::to_owned)).unwrap()
    }

    /// Equal executables pass, and a missing pair is not counted and fails.
    // @decisions: D-2491, D-3246
    #[test]
    fn same_bytes_counts_the_pairs() {
        let all = report(|_, _, _| Some("1"));
        assert_eq!((all.compared, all.same), (25, 40));
        assert_eq!(all.failures, Vec::<String>::new());

        let lost = report(|host, _, _| (host != "macos-aarch64").then_some("1"));
        assert_eq!(lost.compared, 20);
        assert_eq!(
            lost.failures,
            Platform::ALL.map(|p| format!("{p} from macos-aarch64: the host handed over nothing"))
        );
        assert_eq!(report(|_, _, _| None).compared, 0);
    }

    /// A difference names the example, the two hosts and the part. An example
    /// that one host did not build is a failure, and so is a host that nothing
    /// can be compared with.
    // @decisions: D-3246
    #[test]
    fn same_bytes_reports_a_difference() {
        let found = report(|host, platform, name| match (host, platform, name) {
            ("linux-aarch64", "macos-aarch64", "b") => Some("2"),
            ("windows-x86_64", "linux-x86_64", "a") => None,
            (_, "windows-aarch64", _) if host != "windows-aarch64" => None,
            _ => Some("1"),
        });
        for line in [
            "macos-aarch64: b from macos-aarch64 and from linux-aarch64 differ first in .text \
             (4 bytes in both)",
            "linux-x86_64: a from windows-x86_64 is missing: its build failed or did not run",
            "windows-aarch64 from windows-aarch64: no other host has executables to compare with",
        ] {
            assert!(found.failures.iter().any(|l| l == line), "{found:#?}");
        }
        let [detail] = found.details.as_slice() else {
            panic!("{found:#?}");
        };
        assert_eq!(detail.differences, [".text (4 bytes in both)"]);
        assert_eq!(found.compared, 20);
    }
}
