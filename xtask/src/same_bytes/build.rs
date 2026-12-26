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
use cheby_test_support::cross::Exchange;
use cheby_test_support::example::Example;
use cheby_test_support::process::RunOutput;
use cheby_test_support::ui::{RELEASE_FLAG, release_trial_name};

/// The variables that replace a part of a released `cheby`: its `lld`, the
/// packs of the platforms, and the host's runtime archive.
const REPLACING: [&str; 3] = ["CHEBY_LLD", "CHEBY_PACKS", "CHEBY_RT_ARCHIVE"];

/// Builds each of `examples` in both profiles for each of `platforms` with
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
            for flag in [None, Some(RELEASE_FLAG)] {
                let name = match flag {
                    None => ex.name.clone(),
                    Some(_) => release_trial_name(&ex.name),
                };
                let out = FreshDir::create("cheby-same-bytes-build")?;
                // The name of the file is an input of the build (D-934).
                let executable = out.path().join(&ex.name);
                exchange.clear(host.name(), platform.name(), &name)?;
                let built = build(&cheby, ex, platform, flag, &executable, cache.path())?;
                exchange.put_parts(host.name(), platform.name(), &name, &executable)?;
                if flag.is_none() {
                    exchange.put(host.name(), platform.name(), &name, &executable, &built)?;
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

fn build(
    cheby: &Path,
    ex: &Example,
    platform: Platform,
    flag: Option<&str>,
    executable: &Path,
    cache: &Path,
) -> Result<RunOutput, String> {
    let mut command = Command::new(cheby);
    command
        .current_dir(&ex.dir)
        .args(["build", "--platform", platform.name(), "-o"])
        .arg(executable)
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
        "`cheby build --platform {platform}` of {} failed ({})\nstdout:\n{}\nstderr:\n{}",
        ex.name,
        output.describe_status(),
        output.stdout,
        output.stderr
    ))
}
