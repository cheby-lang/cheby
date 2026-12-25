//! The `@cross` trials of the conformance harness (D-3197): each example is
//! built for each platform on one job, and runs on that platform's job.
//!
//! The two jobs share a directory by hand, such as an artifact of CI. A
//! build puts its executable at `<dir>/<host>/<platform>/<example>`, and
//! what `cheby build` printed beside it as `<example>.stdout` and
//! `<example>.stderr`, so that a run is compared as an `@aot` trial is
//! ([`crate::aot::check`]). An executable is there only when its build
//! succeeded.
//!
//! - `<example>@cross=<platform>` builds, where [`BUILD_ENV`] names the
//!   directory.
//! - `<example>@cross-run=<host>` runs what `<host>` built for this
//!   platform, where [`RUN_ENV`] names the directory.
//!
//! Without the variable the trials are ignored, as `@js` trials are without
//! a host. A pair of host and platform is also ignored when it cannot be
//! built for a reason that is not the compiler's: a link for Windows needs
//! libraries of Microsoft, whose terms a person accepts, so those pairs are
//! on only where `CHEBY_WINDOWS_LIBS` names a directory that has them
//! ([`has_windows_libs`]). The run is ignored when the host handed over
//! nothing for the platform ([`Exchange::has`]).
//!
//! A build also hands over `<example>.parts`, the hashes of the executable's
//! parts ([`parts`]), and `<example>@cross=<platform>@release` those of a
//! release build, as `<example>@release.parts`, and nothing else. `cargo xtask
//! same-bytes` compares the lists of the hosts (D-3246).

mod dbi;
pub mod parts;
pub mod pdb;

use std::fs;
use std::path::{Path, PathBuf};

use crate::process::RunOutput;

use self::parts::Part;

/// Names the directory that the build trials write into.
pub const BUILD_ENV: &str = "CHEBY_CROSS_BUILD";
/// Names the directory that the run trials read.
pub const RUN_ENV: &str = "CHEBY_CROSS_RUN";
/// Names fetched libraries of Microsoft (D-3165).
pub const WINDOWS_LIBS_ENV: &str = "CHEBY_WINDOWS_LIBS";

/// The name of the trial that builds `example` for `platform`.
#[must_use]
pub fn build_trial_name(example: &str, platform: &str) -> String {
    format!("{example}@cross={platform}")
}

/// The name of the trial that runs what `host` built.
#[must_use]
pub fn run_trial_name(example: &str, host: &str) -> String {
    format!("{example}@cross-run={host}")
}

/// Whether `libs`, the value of [`WINDOWS_LIBS_ENV`], holds the libraries of
/// `platform`: they are in `<platform>-<ID>/` (D-3132).
#[must_use]
pub fn has_windows_libs(libs: Option<&Path>, platform: &str) -> bool {
    let Some(entries) = libs.and_then(|dir| fs::read_dir(dir).ok()) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .strip_prefix(platform)
            .is_some_and(|rest| rest.starts_with('-'))
    })
}

/// The directory that the jobs share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    dir: PathBuf,
}

impl Exchange {
    /// The directory that the variable `name` names; `None` when it is unset
    /// or empty.
    ///
    /// # Errors
    ///
    /// A relative path, since each trial runs in a directory of its own.
    pub fn from_env(name: &str) -> Result<Option<Self>, String> {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(|value| Self::new(PathBuf::from(value)).map_err(|e| format!("{name}: {e}")))
            .transpose()
    }

    /// The directory `dir`.
    ///
    /// # Errors
    ///
    /// A relative path.
    pub fn new(dir: PathBuf) -> Result<Self, String> {
        if dir.is_absolute() {
            Ok(Self { dir })
        } else {
            Err(format!("`{}` is not an absolute path", dir.display()))
        }
    }

    fn pair(&self, host: &str, platform: &str) -> PathBuf {
        self.dir.join(host).join(platform)
    }

    /// Whether `host` handed over anything for `platform`.
    #[must_use]
    pub fn has(&self, host: &str, platform: &str) -> bool {
        self.pair(host, platform).is_dir()
    }

    /// Removes what an earlier build of `example` left, so that a failed one
    /// hands over nothing. The pair's directory is made, so the run trial
    /// then fails and is not ignored.
    ///
    /// # Errors
    ///
    /// Describes a failed write.
    pub fn clear(&self, host: &str, platform: &str, example: &str) -> Result<(), String> {
        let dir = self.pair(host, platform);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for name in files(example) {
            let path = dir.join(name);
            if path.exists() {
                fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    /// Hands `executable` over with what its `build` printed. The executable
    /// comes last.
    ///
    /// # Errors
    ///
    /// Describes a failed write.
    pub fn put(
        &self,
        host: &str,
        platform: &str,
        example: &str,
        executable: &Path,
        build: &RunOutput,
    ) -> Result<(), String> {
        let dir = self.pair(host, platform);
        let [program, stdout, stderr, _] = files(example).map(|name| dir.join(name));
        for (path, text) in [(stdout, &build.stdout), (stderr, &build.stderr)] {
            fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        fs::copy(executable, &program)
            .map(drop)
            .map_err(|e| format!("{}: {e}", program.display()))
    }

    /// Hands the hashes of the parts of `executable` over under `name`, an
    /// example or its release build (D-3246).
    ///
    /// # Errors
    ///
    /// A file that is no executable, or a failed write.
    pub fn put_parts(
        &self,
        host: &str,
        platform: &str,
        name: &str,
        executable: &Path,
    ) -> Result<(), String> {
        let path = self.parts_file(host, platform, name);
        fs::write(&path, parts::write(&parts::of(executable)?))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The parts that `host` handed over for `platform` under `name`; `None`
    /// when it handed over none.
    ///
    /// # Errors
    ///
    /// A list that cannot be read.
    pub fn parts(
        &self,
        host: &str,
        platform: &str,
        name: &str,
    ) -> Result<Option<Vec<Part>>, String> {
        let path = self.parts_file(host, platform, name);
        if !path.is_file() {
            return Ok(None);
        }
        let error = |e: String| format!("{}: {e}", path.display());
        let text = fs::read_to_string(&path).map_err(|e| error(e.to_string()))?;
        parts::read(&text).map(Some).map_err(error)
    }

    fn parts_file(&self, host: &str, platform: &str, name: &str) -> PathBuf {
        let [_, _, _, parts] = files(name);
        self.pair(host, platform).join(parts)
    }

    /// Copies the executable of `example` that `host` built for `platform` to
    /// `to`, where it may be run, and returns what its build printed. An
    /// artifact of CI keeps no mode, so the copy gets one.
    ///
    /// # Errors
    ///
    /// Says that the host handed over no such executable, or describes a
    /// failed copy.
    pub fn take(
        &self,
        host: &str,
        platform: &str,
        example: &str,
        to: &Path,
    ) -> Result<RunOutput, String> {
        let dir = self.pair(host, platform);
        let [program, stdout, stderr, _] = files(example).map(|name| dir.join(name));
        if !program.is_file() {
            return Err(format!(
                "{host} handed over no executable of {example} for {platform}: its build failed \
                 or did not run"
            ));
        }
        let read =
            |path: &Path| fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
        let build = RunOutput {
            status: Some(0),
            stdout: read(&stdout)?,
            stderr: read(&stderr)?,
            timed_out: false,
        };
        fs::copy(&program, to).map_err(|e| format!("{}: {e}", to.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(to, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", to.display()))?;
        }
        Ok(build)
    }
}

/// The names of what a build of `example` hands over: the executable, what
/// `cheby build` printed, and the parts. No example's name has a dot.
fn files(example: &str) -> [String; 4] {
    [
        example.to_owned(),
        format!("{example}.stdout"),
        format!("{example}.stderr"),
        format!("{example}.parts"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::FreshDir;

    #[test]
    fn cross_trial_names() {
        assert_eq!(
            build_trial_name("001_hello_world", "windows-aarch64"),
            "001_hello_world@cross=windows-aarch64"
        );
        assert_eq!(
            run_trial_name("001_hello_world", "linux-x86_64"),
            "001_hello_world@cross-run=linux-x86_64"
        );
    }

    /// What one job puts, the other takes, runnable; a build that failed
    /// after an earlier one leaves nothing, which the run reports.
    // @decisions: D-3197
    #[test]
    fn cross_exchange() {
        let scratch = FreshDir::create("cheby-cross").unwrap();
        let exchange = Exchange::new(scratch.path().join("shared")).unwrap();
        let (host, platform, name) = ("linux-x86_64", "macos-aarch64", "022_bank_accounts");
        assert!(!exchange.has(host, platform));
        let program = scratch.path().join("program");
        fs::write(&program, "program").unwrap();
        let build = RunOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: "warning\n".to_owned(),
            timed_out: false,
        };
        exchange.clear(host, platform, name).unwrap();
        exchange
            .put(host, platform, name, &program, &build)
            .unwrap();
        assert!(exchange.has(host, platform));
        assert!(!exchange.has(platform, host));

        assert_eq!(exchange.parts(host, platform, name), Ok(None));
        let this = std::env::current_exe().unwrap();
        exchange.put_parts(host, platform, name, &this).unwrap();
        assert_eq!(
            exchange.parts(host, platform, name).unwrap(),
            Some(parts::of(&this).unwrap())
        );
        assert!(exchange.put_parts(host, platform, name, &program).is_err());

        let copy = scratch.path().join("copy");
        let taken = exchange.take(host, platform, name, &copy).unwrap();
        assert_eq!(taken.stderr, "warning\n");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "program");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }

        exchange.clear(host, platform, name).unwrap();
        assert!(exchange.has(host, platform));
        assert_eq!(exchange.parts(host, platform, name), Ok(None));
        let error = exchange.take(host, platform, name, &copy).unwrap_err();
        assert!(error.contains("handed over no executable"), "{error}");
        assert!(Exchange::new(PathBuf::from("shared")).is_err());
    }

    /// The pairs for Windows wait for its libraries.
    // @decisions: D-3197
    #[test]
    fn cross_windows_needs_its_libraries() {
        let scratch = FreshDir::create("cheby-cross-libs").unwrap();
        assert!(!has_windows_libs(None, "windows-x86_64"));
        assert!(!has_windows_libs(Some(scratch.path()), "windows-x86_64"));
        fs::create_dir(scratch.path().join("windows-x86_64-0123")).unwrap();
        assert!(has_windows_libs(Some(scratch.path()), "windows-x86_64"));
        assert!(!has_windows_libs(Some(scratch.path()), "windows-aarch64"));
    }
}
