//! The solver of `cheby verify`: Z3 at the version this `cheby` pins
//! (D-2348, D-2539), fetched from its mirror and checked (D-2540, D-2704 to
//! D-2707).
//!
//! - `CHEBY_Z3` names a `z3` executable by an absolute path, such as one
//!   built from source or a distribution's package. Nothing is fetched, and
//!   no sum is checked: the user chose the file.
//! - Otherwise the solver is the mirror's asset for the host's platform,
//!   `z3-<version>-<platform>.tar.gz` in the release `z3-<version>` of the
//!   repository's releases, or of `CHEBY_RELEASES_URL` as for `cheby self
//!   update` (D-2122). It is downloaded with the `curl` on `PATH` into a
//!   new directory under the build cache's `v1/solver/`, checked against
//!   the sum that [`SUMS`] pins, unpacked with the `tar` on `PATH`, and
//!   renamed into `v1/solver/z3-<version>-<platform>-<sum>/`, so a
//!   directory there was checked when it was fetched. The executable's own
//!   sum is written beside it then, and every run hashes the executable
//!   and compares before it runs the solver: a file that changed is
//!   fetched again (D-2707).
//! - Before any proof, [`check`] sends the solver a fixed query: it must
//!   say that it is the pinned version and that an unsatisfiable query is
//!   `unsat`, with a fixed seed and a limit on steps (D-2348).

use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The version of Z3 that this `cheby` pins (D-2539, D-2704). The mirror's
/// release is `z3-<version>`, and `cargo xtask z3` builds the same one.
pub(crate) const Z3_VERSION: &str = "5.5.0";

/// The variable that names a `z3` executable by an absolute path
/// (D-2707).
pub(crate) const Z3_VAR: &str = "CHEBY_Z3";

/// The sums of the mirror's assets that this `cheby` accepts, in the form
/// of `SHA256SUMS` (D-2540, D-2705).
pub(crate) const SUMS: &str = include_str!("z3.sha256");

/// The query of [`check`]: the solver's version, then a fact and its
/// negation, which must be `unsat`, with a fixed seed and a limit on steps
/// (D-2348, D-2707).
const QUERY: &str = "(set-option :random-seed 0)
(set-option :rlimit 1000000)
(get-info :version)
(declare-const x Int)
(assert (> x 0))
(assert (< x 1))
(check-sat)
(exit)
";

/// The name of the file beside the executable that holds its SHA-256,
/// written when the solver was fetched (D-2707).
const EXECUTABLE_SUM: &str = "executable.sha256";

/// The platform of §13.1 that this `cheby` runs on, as the mirror names
/// its assets; `None` on a platform that has no mirror.
#[must_use]
pub(crate) const fn host_platform() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-aarch64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x86_64")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("linux-aarch64")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x86_64")
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        Some("windows-aarch64")
    } else {
        None
    }
}

/// The mirror's asset for `platform`.
#[must_use]
pub(crate) fn asset(platform: &str) -> String {
    format!("z3-{Z3_VERSION}-{platform}.tar.gz")
}

/// The file name of the executable on this host.
fn executable_name() -> String {
    format!("z3{}", std::env::consts::EXE_SUFFIX)
}

/// Where a fetched solver comes from and goes to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mirror<'a> {
    /// The releases of the repository, or `CHEBY_RELEASES_URL` (D-2122).
    pub(crate) releases: &'a str,
    /// The host's platform, [`host_platform`].
    pub(crate) platform: Option<&'a str>,
    /// The pinned sums, [`SUMS`].
    pub(crate) sums: &'a str,
    /// The cache's `v1/solver/`.
    pub(crate) dir: &'a Path,
}

/// The solver a run uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Solver {
    /// The executable.
    pub(crate) path: PathBuf,
    /// Whether `CHEBY_Z3` named it.
    pub(crate) named: bool,
}

/// A tool error, with the help line that follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SolverError {
    pub(crate) message: String,
    pub(crate) help: Option<String>,
}

impl SolverError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            help: None,
        }
    }

    fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}

/// The help of an error that only another solver gets past.
fn named_help() -> String {
    format!("set {Z3_VAR} to the absolute path of a `z3` {Z3_VERSION} executable")
}

/// The solver of this run: the one `named`, the value of `CHEBY_Z3`,
/// names, else the mirror's, fetched into the cache the first time
/// (D-2707).
///
/// # Errors
///
/// A relative or missing `CHEBY_Z3`, a platform without a mirror or
/// without a pinned sum, a missing `curl` or `tar`, a failed download, a
/// sum that differs, and an archive without the executable.
pub(crate) fn locate(named: Option<&OsStr>, mirror: &Mirror<'_>) -> Result<Solver, SolverError> {
    if let Some(value) = named.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(SolverError::new(format!(
                "{Z3_VAR} must be an absolute path, not `{}`",
                path.display()
            )));
        }
        if !path.is_file() {
            return Err(SolverError::new(format!(
                "{Z3_VAR} names `{}`, which is no file",
                path.display()
            )));
        }
        return Ok(Solver { path, named: true });
    }
    let platform = mirror.platform.ok_or_else(|| {
        SolverError::new("Z3 has no mirror for the platform this `cheby` runs on")
            .with_help(named_help())
    })?;
    let asset = asset(platform);
    let sum = sum_of(mirror.sums, &asset).ok_or_else(|| {
        SolverError::new(format!(
            "this `cheby` holds no sum of Z3 {Z3_VERSION} for {platform}, so it cannot fetch \
             the solver"
        ))
        .with_help(named_help())
    })?;
    let short = sum.get(..16).unwrap_or(&sum);
    let dir = mirror
        .dir
        .join(format!("z3-{Z3_VERSION}-{platform}-{short}"));
    let path = dir.join(executable_name());
    if installed(&dir, &path)? {
        return Ok(Solver { path, named: false });
    }
    // A directory whose executable changed is fetched again.
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|e| SolverError::new(format!("cannot remove `{}`: {e}", dir.display())))?;
    }
    fetch(mirror, platform, &asset, &sum, &dir)?;
    if installed(&dir, &path)? {
        Ok(Solver { path, named: false })
    } else {
        Err(SolverError::new(format!(
            "the fetched solver at `{}` does not match the sum written beside it",
            path.display()
        )))
    }
}

/// Whether `dir` holds the executable `path` whose SHA-256 is the one
/// written beside it when it was fetched (D-2707).
fn installed(dir: &Path, path: &Path) -> Result<bool, SolverError> {
    let Ok(recorded) = fs::read_to_string(dir.join(EXECUTABLE_SUM)) else {
        return Ok(false);
    };
    let Ok(bytes) = fs::read(path) else {
        return Ok(false);
    };
    Ok(sha256(&bytes)? == recorded.trim())
}

/// Downloads, checks and unpacks `asset` into `dir` (D-2707).
fn fetch(
    mirror: &Mirror<'_>,
    platform: &str,
    asset: &str,
    sum: &str,
    dir: &Path,
) -> Result<(), SolverError> {
    fs::create_dir_all(mirror.dir).map_err(|e| {
        SolverError::new(format!(
            "cannot create `{}` to fetch the solver: {e}",
            mirror.dir.display()
        ))
    })?;
    let work = WorkDir::new(mirror.dir)?;
    let releases = mirror.releases.trim_end_matches('/');
    let url = format!("{releases}/download/z3-{Z3_VERSION}/{asset}");
    let archive = work.path.join(asset);
    let mut curl = Command::new("curl");
    curl.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--retry",
        "2",
    ])
    .arg("--output")
    .arg(&archive)
    .arg(&url);
    run_tool(curl, "curl", &format!("download `{url}`"))?;
    let bytes = fs::read(&archive)
        .map_err(|e| SolverError::new(format!("cannot read `{}`: {e}", archive.display())))?;
    if sha256(&bytes)? != sum {
        return Err(SolverError::new(format!(
            "the downloaded `{asset}` does not match the sum that this `cheby` holds, so \
             it was not run"
        )));
    }
    // `tar` runs in the work directory with relative names: GNU tar reads
    // `D:\…` as a remote host's file.
    let mut tar = Command::new("tar");
    tar.current_dir(&work.path)
        .arg("-xzf")
        .arg(asset)
        .arg("-C")
        .arg("unpacked");
    fs::create_dir(work.path.join("unpacked")).map_err(|e| {
        SolverError::new(format!(
            "cannot create a directory in `{}`: {e}",
            work.path.display()
        ))
    })?;
    run_tool(tar, "tar", &format!("unpack `{asset}`"))?;
    let top = work
        .path
        .join("unpacked")
        .join(format!("z3-{Z3_VERSION}-{platform}"));
    let executable = top.join(executable_name());
    let bytes = fs::read(&executable).map_err(|_| {
        SolverError::new(format!(
            "`{asset}` holds no `z3-{Z3_VERSION}-{platform}/{}`",
            executable_name()
        ))
    })?;
    let written = top.join(EXECUTABLE_SUM);
    fs::write(&written, format!("{}\n", sha256(&bytes)?))
        .map_err(|e| SolverError::new(format!("cannot write `{}`: {e}", written.display())))?;
    if let Err(e) = fs::rename(&top, dir) {
        // Another command may have put the same solver there first.
        if !dir.join(EXECUTABLE_SUM).is_file() {
            return Err(SolverError::new(format!(
                "cannot move the solver to `{}`: {e}",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// What [`check`] found: the version that the solver printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checked {
    pub(crate) version: String,
}

/// Runs `solver` on the fixed query (D-2707): it must print the pinned
/// version, and `unsat`.
///
/// # Errors
///
/// A solver that does not run, prints another version, or answers
/// otherwise.
pub(crate) fn check(solver: &Solver) -> Result<Checked, SolverError> {
    let shown = solver.path.display();
    let mut command = Command::new(&solver.path);
    command
        .args(["-smt2", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| SolverError::new(format!("cannot run the solver `{shown}`: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A solver that exits before it reads fails below.
        let _ = stdin.write_all(QUERY.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| SolverError::new(format!("cannot run the solver `{shown}`: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines().map(str::trim);
    let version = lines
        .next()
        .and_then(|line| line.strip_prefix("(:version \""))
        .and_then(|rest| rest.strip_suffix("\")"))
        .map(str::to_owned);
    let answer = lines.next();
    let help = || {
        if solver.named {
            named_help()
        } else {
            "delete the directory to fetch the solver again".to_owned()
        }
    };
    let Some(version) = version else {
        return Err(SolverError::new(format!(
            "the solver `{shown}` does not answer as Z3 does: {}",
            printed(&output)
        ))
        .with_help(help()));
    };
    let pinned = version == Z3_VERSION
        || version
            .strip_prefix(Z3_VERSION)
            .is_some_and(|rest| rest.starts_with(' '));
    if !pinned {
        return Err(SolverError::new(format!(
            "the solver `{shown}` is Z3 {version}, but this `cheby` proves with Z3 {Z3_VERSION}"
        ))
        .with_help(help()));
    }
    if answer != Some("unsat") || !output.status.success() {
        return Err(SolverError::new(format!(
            "the solver `{shown}` gets a fixed query wrong: {}",
            printed(&output)
        ))
        .with_help(help()));
    }
    Ok(Checked { version })
}

/// What a process printed, for an error.
fn printed(output: &Output) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = text.trim();
    if text.is_empty() {
        format!("it printed nothing ({})", output.status)
    } else {
        format!("it printed `{}` ({})", text.escape_debug(), output.status)
    }
}

/// The sum of `asset` in the text of a `SHA256SUMS` file, whose lines are
/// a lowercase hex sum, two spaces (or a space and `*`) and a name; lines
/// that start with `#` are comments.
#[must_use]
pub(crate) fn sum_of(sums: &str, asset: &str) -> Option<String> {
    sums.lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            let (sum, name) = line.split_once(' ')?;
            let name = name.trim_start_matches([' ', '*']);
            let well_formed = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
            (name == asset && well_formed).then(|| sum.to_ascii_lowercase())
        })
}

/// The SHA-256 of `bytes`. `ring`, which is several times faster, is not
/// built for Windows until M6 brings it up (D-1011).
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the other platforms' hash can fail"
)]
fn sha256(bytes: &[u8]) -> Result<String, SolverError> {
    Ok(cheby_driver::proofs::sha256_hex(bytes))
}

/// The SHA-256 of `bytes`.
#[cfg(not(windows))]
fn sha256(bytes: &[u8]) -> Result<String, SolverError> {
    cheby_pkg::sha256_hex(bytes)
        .map_err(|e| SolverError::new(format!("cannot compute the solver's SHA-256: {e}")))
}

/// Runs `command`, `name` in messages; a missing program and a failure
/// are tool errors that say what it was doing.
fn run_tool(mut command: Command, name: &str, doing: &str) -> Result<Output, SolverError> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| {
        SolverError::new(if e.kind() == std::io::ErrorKind::NotFound {
            format!("`cheby verify` needs `{name}` on `PATH` to {doing}")
        } else {
            format!("cannot run `{name}` to {doing}: {e}")
        })
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        Err(SolverError::new(if stderr.is_empty() {
            format!("cannot {doing}: `{name}` failed ({})", output.status)
        } else {
            format!("cannot {doing}: {stderr}")
        }))
    }
}

/// A new directory under `v1/solver/`, so the final rename stays on one
/// file system, deleted on drop.
struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new(parent: &Path) -> Result<Self, SolverError> {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".fetch-{}-{n}", std::process::id()));
        fs::create_dir(&path).map_err(|e| {
            SolverError::new(format!(
                "cannot create `{}` to fetch the solver: {e}",
                path.display()
            ))
        })?;
        Ok(Self { path })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(all(test, unix))]
#[path = "solver_tests.rs"]
mod tests;
