//! The solver of the tests that prove with `cheby verify` (D-2890).

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::cache::{CACHE_ENV, FreshDir};
use crate::process;

/// How long `cheby verify` may take to fetch the solver.
const TIMEOUT: Duration = Duration::from_secs(300);

/// The pinned Z3: `CHEBY_Z3` when the test run has it, or the one that
/// `cheby verify` of the binary `cheby` fetches into a cache under `tmp`, the
/// target directory's, shared by every test. `None`, with a message, when
/// neither works.
///
/// # Panics
///
/// Under `CI`, which would otherwise be green with nothing proved.
// @decisions: D-2890
#[must_use]
pub fn real_z3(cheby: &str, tmp: &str) -> Option<String> {
    if let Some(named) = std::env::var_os("CHEBY_Z3") {
        return Some(named.to_string_lossy().into_owned());
    }
    let cache = Path::new(tmp).join("cli-verify-z3-cache");
    if let Some(found) = find(&cache) {
        return Some(found);
    }
    let why = match fetch(cheby, &cache) {
        Ok(stderr) => match find(&cache) {
            Some(found) => return Some(found),
            None => stderr,
        },
        Err(message) => message,
    };
    let why = format!("no Z3 to prove with: set CHEBY_Z3, or let `cheby verify` fetch it: {why}");
    let ci = std::env::var_os("CI").is_some_and(|v| !v.is_empty() && v != "false");
    assert!(!ci, "{why}");
    eprintln!("skipped: {why}");
    None
}

/// The solver in the build cache `cache`.
fn find(cache: &Path) -> Option<String> {
    let mut found: Vec<_> = std::fs::read_dir(cache.join("v1/solver"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| {
            entry
                .path()
                .join(format!("z3{}", std::env::consts::EXE_SUFFIX))
        })
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.pop().map(|path| path.display().to_string())
}

/// Runs `cheby verify` with a module to prove, which fetches the solver, and
/// gives what it printed on standard error.
fn fetch(cheby: &str, cache: &Path) -> Result<String, String> {
    let dir = FreshDir::create("verify-z3")?;
    let root = dir.path();
    let write = |path: &str, text: &str| {
        std::fs::write(root.join(path), text).map_err(|e| format!("cannot write {path}: {e}"))
    };
    std::fs::create_dir_all(root.join("src")).map_err(|e| e.to_string())?;
    write(
        "cheby.toml",
        "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [\"app\"]\n",
    )?;
    write(
        "src/main.cheby",
        "//! A module to prove.\n\nfn main() {\n  Nil\n}\n",
    )?;
    let mut cmd = Command::new(cheby);
    cmd.args(["--color=never", "verify"])
        .current_dir(root)
        .env(CACHE_ENV, cache)
        .env_remove("CHEBY_Z3");
    process::run(cmd, None, TIMEOUT).map(|out| out.stderr)
}
