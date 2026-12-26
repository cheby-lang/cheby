//! `cargo xtask same-bytes DIR --cheby PATH` (D-3273): builds examples with a
//! released `cheby` and hands them over as the `@cross` trials do.
//!
//! `PATH` runs as a user's `cheby` does: with the `lld` and the host's pack
//! that it holds, and with the packs of the other platforms from the release
//! that `CHEBY_RELEASES_URL` names. The variables that would give it others are
//! removed. One fresh cache serves all builds. A `cheby` that wrote no `lld`
//! of its own into it is not a released one, and fails the command.

use std::path::Path;
use std::process::Command;

use cheby_driver::Platform;
use cheby_test_support::cache::FreshDir;
use cheby_test_support::cross::{Build, Exchange, copy_package};
use cheby_test_support::example::Example;
use cheby_test_support::process::RunOutput;

/// The variables that replace a part of a released `cheby`: its `lld`, the
/// packs of the platforms, and the host's runtime archive.
const REPLACING: [&str; 3] = ["CHEBY_LLD", "CHEBY_PACKS", "CHEBY_RT_ARCHIVE"];

/// Makes each build of `examples` ([`Build::of`]) for each of `platforms` with
/// `cheby`, into `exchange`.
pub(super) fn run(
    cheby: &Path,
    examples: &[Example],
    platforms: &[Platform],
    exchange: &Exchange,
) -> Result<(), String> {
    let host = Platform::host().ok_or("this host is no platform of Cheby")?;
    let cheby = std::path::absolute(cheby).map_err(|e| format!("{}: {e}", cheby.display()))?;
    let cache = FreshDir::create("cheby-same-bytes-cache")?;
    for ex in examples {
        for &platform in platforms {
            for kind in Build::of(&ex.name) {
                let name = kind.name(&ex.name);
                let out = FreshDir::create("cheby-same-bytes-build")?;
                // The name of the file is an input of the build (D-934).
                let file = out.path().join(&ex.name);
                let (host, to) = (host.name(), platform.name());
                exchange.clear(host, to, &name)?;
                let build = |dir: &Path, output: Option<&Path>| {
                    build(&cheby, dir, platform, kind.flag(), output, cache.path())
                        .map_err(|e| format!("{name}: {e}"))
                };
                if kind == Build::DefaultOutput {
                    copy_package(&ex.dir, &file)?;
                    build(&file, None)?;
                    exchange.put_package(host, to, &name, &file)?;
                } else {
                    let said = build(&ex.dir, Some(&file))?;
                    exchange.put_parts(host, to, &name, &file)?;
                    if kind == Build::Debug {
                        exchange.put(host, to, &name, &file, &said)?;
                    }
                }
                println!("{name} for {platform}");
            }
        }
    }
    let linker = cache.path().join("v1").join(cheby_link::linker::CACHE_DIR);
    let own = std::fs::read_dir(&linker).is_ok_and(|mut entries| entries.next().is_some());
    if own {
        Ok(())
    } else {
        Err(format!(
            "{} links with no `lld` of its own, so it is no released `cheby` (D-2599)",
            cheby.display()
        ))
    }
}

/// Builds the package `dir` with `flag` as `output`, or without `-o`.
fn build(
    cheby: &Path,
    dir: &Path,
    platform: Platform,
    flag: Option<&str>,
    output: Option<&Path>,
    cache: &Path,
) -> Result<RunOutput, String> {
    let mut command = Command::new(cheby);
    command
        .current_dir(dir)
        .args(["build", "--platform", platform.name()])
        .args(output.map(|_| "-o"))
        .args(output)
        .args(flag)
        .env("CHEBY_CACHE", cache);
    for name in REPLACING {
        command.env_remove(name);
    }
    let output = command
        .output()
        .map_err(|e| format!("cannot run {}: {e}", cheby.display()))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let output = RunOutput {
        status: output.status.code(),
        stdout: text(&output.stdout),
        stderr: text(&output.stderr),
        timed_out: false,
    };
    if output.status == Some(0) {
        return Ok(output);
    }
    Err(format!(
        "`cheby build --platform {platform}` failed ({})\nstdout:\n{}\nstderr:\n{}",
        output.describe_status(),
        output.stdout,
        output.stderr
    ))
}
