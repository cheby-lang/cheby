//! `cargo xtask same-bytes DIR` (D-3246, docs/plan/testing.md §6): an
//! executable is the same bytes whichever host built it (D-2491).
//!
//! `DIR` is the directory that the `@cross` trials of the conformance harness
//! fill (`CHEBY_CROSS_BUILD`), merged from every host's. It holds the hashes
//! of the parts of each example's executable, in debug, in release and for a few
//! examples in the other builds of [`Build`] (D-3259, D-3275) ([`cheby_test_support::cross::parts`]). For each platform the lists of
//! every host are compared with those of the first, and a difference is
//! printed with the example, the two hosts and the first part that differs.
//! For one executable of each pair every part that differs follows, with the
//! names in a PDB as each host wrote them (D-3270).
//!
//! The command counts what it compared: each of the 25 pairs of host and
//! platform takes part or is named. A pair that is missing is a failure, so it
//! never passes for an equal one. `--example` and `--platform` name the
//! executables where only some were built, which then must all be there.
//!
//! With `--toolchain-lld` one difference is allowed, between a Windows host and
//! another one: the checksums that `lld` writes into a PDB for input sections
//! without data ([`parts::excused()`], D-3272). ci.yml passes it, because its
//! hosts link with the `lld` of their Rust toolchain, which Rust builds without
//! zlib for Windows and with it for the others. **The option can go when Rust
//! builds its `lld` with the same setting for every host**: then every
//! executable is equal without it, and the summary says that no comparison
//! needed it. Two Windows hosts, and two others, must always be equal.
//!
//! With `--cheby PATH` the command compares nothing: it builds the examples with
//! that released `cheby` for each platform and fills `DIR` ([`build`]). The
//! release workflow compares what the five archives of a release build, with no
//! difference allowed (D-3273).

mod build;

use std::path::PathBuf;

use cheby_driver::Platform;
use cheby_test_support::cross::parts::{self, Part};
use cheby_test_support::cross::{Build, Exchange};
use cheby_test_support::example::{self, Example};

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    /// The directory that the hosts' `@cross` trials wrote
    dir: PathBuf,
    /// An example to compare or to build [default: each that runs on every platform]
    #[arg(long = "example", value_name = "NAME")]
    examples: Vec<String>,
    /// A platform to compare or to build for [default: each]
    #[arg(long = "platform", value_name = "PLATFORM")]
    platforms: Vec<String>,
    /// Allow the one difference between the builds of the Rust toolchain's `lld`
    /// for Windows and for other hosts (D-3272)
    #[arg(long)]
    toolchain_lld: bool,
    /// Build the examples with this released `cheby` into DIR, and compare nothing
    #[arg(long, value_name = "PATH", conflicts_with = "toolchain_lld")]
    cheby: Option<PathBuf>,
}

/// What the comparison found.
#[derive(Debug, Default)]
struct Report {
    /// The pairs that took part.
    compared: usize,
    /// The executables, each on two hosts, that are the same bytes.
    same: usize,
    /// Those that differ only in what [`parts::excused()`] allows.
    excused: usize,
    /// The most checksums that one of these differs in.
    checksums: usize,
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
    let examples = selected(root, &args.examples)?;
    let platforms = platforms(&args.platforms)?;
    let dir = std::path::absolute(&args.dir).map_err(|e| format!("{}: {e}", args.dir.display()))?;
    let exchange = Exchange::new(dir)?;
    if let Some(cheby) = &args.cheby {
        return build::run(cheby, &examples, &platforms, &exchange);
    }
    let names: Vec<String> = examples
        .iter()
        .flat_map(|ex| Build::of(&ex.name).into_iter().map(|b| b.name(&ex.name)))
        .collect();
    let report = compare(&exchange, &platforms, &names, args.toolchain_lld)?;
    print!("{}", text(&report, platforms.len(), names.len()));
    match report.failures.len() {
        0 => Ok(()),
        n => Err(format!("{n} failures: executables differ or are missing")),
    }
}

/// The examples that every platform can build and run, or those of them that
/// `names` has.
fn selected(root: &std::path::Path, names: &[String]) -> Result<Vec<Example>, String> {
    let mut all = example::all(root)?;
    all.retain(Example::runs_from_elsewhere);
    if let Some(name) = names
        .iter()
        .find(|name| all.iter().all(|ex| ex.name != **name))
    {
        return Err(format!(
            "`{name}` is no example that is built for every platform"
        ));
    }
    if !names.is_empty() {
        all.retain(|ex| names.contains(&ex.name));
    }
    Ok(all)
}

/// The platforms `names`, or all.
fn platforms(names: &[String]) -> Result<Vec<Platform>, String> {
    if names.is_empty() {
        return Ok(Platform::ALL.to_vec());
    }
    let find = |name: &String| {
        let found = Platform::ALL.into_iter().find(|p| p.name() == name);
        found.ok_or_else(|| format!("`{name}` is no platform"))
    };
    names.iter().map(find).collect()
}

/// What the command prints, for `platforms` platforms and `names` executables.
fn text(report: &Report, platforms: usize, names: usize) -> String {
    let mut lines = vec![
        "### Same bytes from every host (D-2491)".to_owned(),
        String::new(),
    ];
    lines.extend(report.failures.iter().map(|line| format!("- FAIL {line}")));
    for detail in &report.details {
        lines.extend([String::new(), format!("{}:", detail.title), String::new()]);
        let shown = detail.differences.iter().take(MAX_LINES);
        lines.extend(shown.map(|line| format!("- {line}")));
        let more = detail.differences.len().saturating_sub(MAX_LINES);
        if more > 0 {
            lines.push(format!("- and {more} more"));
        }
    }
    if !report.details.is_empty() {
        lines.push(String::new());
    }
    let pairs = Platform::ALL.len().saturating_mul(platforms);
    lines.push(format!(
        "- {} of {pairs} pairs of host and platform compared, {names} executables each",
        report.compared
    ));
    lines.push(format!(
        "- {} comparisons found the same bytes",
        report.same
    ));
    if report.excused > 0 {
        lines.push(format!(
            "- {} comparisons of a Windows host with another one found the same bytes but for the \
             checksums of input sections without data in the PDB, up to {} in one, and the hashes \
             that follow from them: Rust builds its `lld` without zlib for Windows, which \
             changes these checksums (D-3272)",
            report.excused, report.checksums
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Compares what the hosts handed over in `exchange` for `platforms` under
/// `names`. `toolchain_lld` allows what [`parts::excused()`] finds.
fn compare(
    exchange: &Exchange,
    platforms: &[Platform],
    names: &[String],
    toolchain_lld: bool,
) -> Result<Report, String> {
    let mut report = Report::default();
    for &platform in platforms {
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
            let mut built = Vec::new();
            for &host in &hosts {
                match exchange.parts(host.name(), platform.name(), name)? {
                    Some(parts) => built.push((host, parts)),
                    None => report.failures.push(format!(
                        "{platform}: {name} from {host} is missing: its build failed or did not \
                         run"
                    )),
                }
            }
            compare_one(platform, name, &built, toolchain_lld, &mut report);
        }
    }
    Ok(report)
}

/// Compares the executables of `name` for `platform` that the hosts of `built`
/// made. Each is compared with the first of its own kind, a Windows host or
/// another, and the first Windows host with the first other one.
fn compare_one(
    platform: Platform,
    name: &str,
    built: &[(Platform, Vec<Part>)],
    toolchain_lld: bool,
    report: &mut Report,
) {
    let (windows, others): (Vec<_>, Vec<_>) = built.iter().partition(|(host, _)| host.is_windows());
    let mut pairs = Vec::new();
    for kind in [&others, &windows] {
        if let Some((first, rest)) = kind.split_first() {
            pairs.extend(rest.iter().map(|host| (*first, *host)));
        }
    }
    pairs.extend(others.first().copied().zip(windows.first().copied()));
    for ((other, expected), (host, parts)) in pairs {
        let Some(part) = parts::difference(expected, parts) else {
            report.same = report.same.saturating_add(1);
            continue;
        };
        if toolchain_lld
            && !other.is_windows()
            && host.is_windows()
            && let Some(checksums) = parts::excused(parts, expected)
        {
            report.excused = report.excused.saturating_add(1);
            report.checksums = report.checksums.max(checksums);
            continue;
        }
        let said = format!("{platform}: {name} from {other} and from {host} differ");
        let seen = |detail: &Detail| detail.platform == platform && detail.host == *host;
        if !report.details.iter().any(seen) {
            report.details.push(Detail {
                platform,
                host: *host,
                title: format!("{said} in"),
                differences: parts::differences(expected, parts),
            });
        }
        report.failures.push(format!("{said} first in {part}"));
    }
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
        compare(&exchange, &Platform::ALL, &names.map(str::to_owned), true).unwrap()
    }

    /// The parts of an executable for Windows whose PDB has `ones` checksums
    /// of `0xffffffff`, and `rest` as the hash of all that no checksum decides.
    fn with_pdb(ones: usize, rest: &str) -> String {
        format!(
            "{ones}{rest} 8 the whole file\n\
             {ones}{rest} 8 the PDB\n\
             0 0 the PDB's checksums of no data that are 0xffffffff: {ones}\n\
             {rest} 8 the PDB without its hash and with every checksum of no data 0\n\
             {rest} 8 the whole file without the hashes that follow from the PDB\n"
        )
    }

    /// The report on one executable for `windows-x86_64`, of which `host` made
    /// what `parts` gives.
    fn windows(toolchain_lld: bool, parts: impl Fn(Platform) -> String) -> Report {
        let scratch = FreshDir::create("cheby-same-bytes").unwrap();
        let exchange = Exchange::new(scratch.path().to_owned()).unwrap();
        for host in Platform::ALL {
            let dir = scratch.path().join(host.name()).join("windows-x86_64");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("a.parts"), parts(host)).unwrap();
        }
        let platform = platforms(&["windows-x86_64".to_owned()]).unwrap();
        compare(&exchange, &platform, &["a".to_owned()], toolchain_lld).unwrap()
    }

    /// With the toolchain's `lld` a Windows host may differ from another host in
    /// the checksums of no data, which the summary counts apart. Without the
    /// option nothing may differ.
    // @decisions: D-3272
    #[test]
    fn same_bytes_allows_the_checksums_of_the_toolchains_lld() {
        let ones = |host: Platform| with_pdb(if host.is_windows() { 0 } else { 7 }, "5");
        let found = windows(true, ones);
        assert_eq!(found.failures, Vec::<String>::new());
        assert_eq!((found.same, found.excused, found.checksums), (3, 1, 7));
        let said = text(&found, 1, 1);
        assert!(said.contains("- 5 of 5 pairs"), "{said}");
        assert!(
            said.contains("- 3 comparisons found the same bytes\n"),
            "{said}"
        );
        assert!(said.contains("- 1 comparisons of a Windows host"), "{said}");
        assert!(said.contains("up to 7 in one"), "{said}");

        let strict = windows(false, ones);
        assert_eq!((strict.same, strict.excused), (3, 0));
        assert_eq!(strict.failures.len(), 1, "{strict:#?}");
        // All equal: the summary says nothing of the option.
        let equal = windows(true, |_| with_pdb(0, "5"));
        assert_eq!((equal.same, equal.excused), (4, 0));
        assert!(!text(&equal, 1, 1).contains("D-3272"));
    }

    /// The option allows nothing between two hosts of one kind, no other
    /// difference, and no `0xffffffff` from a Windows host.
    // @decisions: D-3272
    #[test]
    fn same_bytes_allows_nothing_else() {
        type Parts = fn(Platform) -> String;
        let cases: [(&str, Parts); 5] = [
            ("two Windows hosts", |host| {
                with_pdb(usize::from(host.name() != "windows-aarch64"), "5")
            }),
            ("two others", |host| {
                let differs = host.is_windows() || host.name() == "linux-aarch64";
                with_pdb(usize::from(!differs), "5")
            }),
            ("another byte", |host| {
                let windows = host.is_windows();
                with_pdb(usize::from(!windows), if windows { "6" } else { "5" })
            }),
            ("the other way round", |host| {
                with_pdb(usize::from(host.is_windows()), "5")
            }),
            ("both have some", |host| {
                with_pdb(if host.is_windows() { 1 } else { 2 }, "5")
            }),
        ];
        for (case, parts) in cases {
            let found = windows(true, parts);
            assert_eq!(found.failures.len(), 1, "{case}: {found:#?}");
        }
    }

    /// The names of examples and platforms are checked, so that a misspelled
    /// one does not leave a comparison out.
    // @decisions: D-3273
    #[test]
    fn same_bytes_of_some_examples() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = root.parent().unwrap();
        let names = |names: &[&str]| -> Vec<String> {
            let names: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
            let found = selected(root, &names).unwrap();
            found.into_iter().map(|ex| ex.name).collect()
        };
        assert_eq!(names(&["036_process", "001_hello_world"]).len(), 2);
        assert!(names(&[]).len() > 30);
        // One with C code is built for its own platform alone.
        for name in ["020_ffi_handle", "001_hello"] {
            assert!(selected(root, &[name.to_owned()]).is_err());
        }
        assert_eq!(platforms(&[]).unwrap(), Platform::ALL);
        assert!(platforms(&["windows".to_owned()]).is_err());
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
