//! `cheby self update` (D-2122): replaces the running `cheby` with a
//! release from the repository's GitHub Releases (D-2114).
//!
//! Only a `cheby` that `cargo xtask dist` stamped updates itself, since a
//! build from source would be replaced by a binary of another build
//! (D-2117). The release's directory holds `version.txt`, `SHA256SUMS` and
//! `cheby-<target>.tar.gz`: `latest/download/` for the newest stable
//! release, `download/nightly/` for the nightly and `download/v<version>/`
//! for one stable release, under `CHEBY_RELEASES_URL` or the repository's
//! releases. The `curl` and `tar` on `PATH` download and unpack, as `git`
//! fetches (D-1876). The new binary is unpacked into a directory beside the
//! old one, checked against `SHA256SUMS` and its own `--version`, and
//! renamed over the old one, so a failure at any step leaves it in place.
//!
//! Windows does not replace a program that runs, but it renames one, so the
//! old binary goes aside first ([`swap`], D-3243).

mod swap;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The releases of the repository (D-2114).
pub(crate) const DEFAULT_RELEASES: &str = "https://github.com/cheby-lang/cheby/releases";

/// The variable that replaces [`DEFAULT_RELEASES`], for tests (D-2121,
/// D-2122).
pub(crate) const RELEASES_VAR: &str = "CHEBY_RELEASES_URL";

/// A release channel (D-2117).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Stable,
    Nightly,
}

/// The releases that this `cheby` fetches from: `CHEBY_RELEASES_URL`'s, or
/// the repository's.
pub(crate) fn releases() -> String {
    std::env::var(RELEASES_VAR)
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASES.to_owned())
}

/// The directory under `releases` of the release that a `cheby` of
/// `channel` came with, whose workspace version is `version` (D-3192).
fn own_release(releases: &str, channel: Channel, version: &str) -> String {
    let releases = releases.trim_end_matches('/');
    match channel {
        Channel::Stable => format!("{releases}/download/v{version}"),
        Channel::Nightly => format!("{releases}/download/nightly"),
    }
}

/// Registers `packs`, those that the running `cheby` holds, with the release
/// it came with (D-3191, D-3192). A build from source came with none.
pub(crate) fn hold_packs(packs: &'static [cheby_driver::packs::Pack]) {
    let Some(channel) = Current::running().channel else {
        return;
    };
    if packs.is_empty() {
        return;
    }
    cheby_driver::packs::hold(cheby_driver::packs::Packs {
        release: own_release(&releases(), channel, env!("CARGO_PKG_VERSION")),
        nightly: channel == Channel::Nightly,
        packs,
    });
}

/// Deletes the binaries that updates of this released `cheby` left beside it,
/// which only Windows has (D-3243).
pub(crate) fn sweep_released() {
    if cfg!(windows)
        && Current::running().channel.is_some()
        && let Ok(exe) = std::env::current_exe()
    {
        swap::sweep(&exe);
    }
}

/// What the command line asked for: a channel, or one stable release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) channel: Option<Channel>,
    pub(crate) version: Option<String>,
}

/// The running `cheby`, as its build script stamped it (D-2117).
#[derive(Clone, Debug)]
pub(crate) struct Current {
    /// What `cheby --version` prints, such as `cheby 0.1.0 (1a2b3c4d
    /// 2026-11-30)`.
    pub(crate) version_line: String,
    /// `None` for a build from source.
    pub(crate) channel: Option<Channel>,
    /// The target the release was built for, such as
    /// `aarch64-apple-darwin`.
    pub(crate) target: String,
}

impl Current {
    /// This `cheby`.
    pub(crate) fn running() -> Self {
        let channel = match env!("CHEBY_RELEASE_CHANNEL") {
            "stable" => Some(Channel::Stable),
            "nightly" => Some(Channel::Nightly),
            _ => None,
        };
        Self {
            version_line: format!("cheby {}", env!("CHEBY_VERSION")),
            channel,
            target: env!("CHEBY_RELEASE_TARGET").to_owned(),
        }
    }
}

/// What the command did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The release is the running `cheby`, as its `--version` line.
    UpToDate(String),
    /// The old and the new `--version` lines.
    Updated { from: String, to: String },
}

/// Replaces `exe`, the running `cheby` `current`, with the release that
/// `request` names under `releases` (D-2122).
///
/// # Errors
///
/// A tool error's text: for a build from source, a missing `curl` or
/// `tar`, a failed download, a sum that does not match, a new binary whose
/// `--version` is not the release's, or a binary that cannot be replaced.
/// `exe` is unchanged after each.
pub(crate) fn update(
    current: &Current,
    request: &Request,
    exe: &Path,
    releases: &str,
) -> Result<Outcome, String> {
    let Some(installed) = current.channel else {
        return Err(
            "this `cheby` was built from source, and only a released `cheby` updates itself; \
             build the new version the same way, or install a release with `"
                .to_owned()
                + if cfg!(windows) {
                    "install.ps1"
                } else {
                    "install.sh"
                }
                + "`",
        );
    };
    let channel = request
        .channel
        .or_else(|| request.version.as_ref().map(|_| Channel::Stable))
        .unwrap_or(installed);
    let releases = releases.trim_end_matches('/');
    let dir = match (channel, &request.version) {
        (Channel::Stable, Some(version)) => {
            let version = version.strip_prefix('v').unwrap_or(version);
            format!("{releases}/download/v{version}")
        }
        (Channel::Stable, None) => format!("{releases}/latest/download"),
        (Channel::Nightly, _) => format!("{releases}/download/nightly"),
    };
    let exe = cheby_pkg::canonicalize(exe)
        .map_err(|e| format!("cannot find the running `cheby` `{}`: {e}", exe.display()))?;
    let parent = exe
        .parent()
        .ok_or_else(|| format!("`{}` has no directory", exe.display()))?;
    let work = WorkDir::new(parent)?;

    let version_file = work.path.join("version.txt");
    download(&format!("{dir}/version.txt"), &version_file)?;
    let wanted = read_text(&version_file)?
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    if !wanted.starts_with("cheby ") {
        return Err(format!(
            "`{dir}/version.txt` does not hold a version of `cheby`"
        ));
    }
    if wanted == current.version_line {
        return Ok(Outcome::UpToDate(wanted));
    }

    let asset = format!("cheby-{}.tar.gz", current.target);
    let archive = work.path.join(&asset);
    download(&format!("{dir}/{asset}"), &archive)?;
    let sums = work.path.join("SHA256SUMS");
    download(&format!("{dir}/SHA256SUMS"), &sums)?;
    let expected = sum_of(&read_text(&sums)?, &asset)
        .ok_or_else(|| format!("the release's `SHA256SUMS` has no line for `{asset}`"))?;
    let bytes =
        fs::read(&archive).map_err(|e| format!("cannot read `{}`: {e}", archive.display()))?;
    let actual = cheby_pkg::sha256_hex(&bytes);
    if actual != expected {
        return Err(format!(
            "the downloaded `{asset}` does not match its sum in the release's `SHA256SUMS`"
        ));
    }

    let unpacked = work.path.join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|e| format!("cannot create `{}`: {e}", unpacked.display()))?;
    // With relative names, since GNU tar reads `D:\…` as a remote host's file.
    let mut tar = Command::new("tar");
    tar.current_dir(&work.path)
        .arg("-xzf")
        .arg(&asset)
        .args(["-C", "unpacked"]);
    run_tool(tar, "tar", "unpack the release")?;
    let new = new_binary(&unpacked)?;
    let mut version = Command::new(&new);
    version.arg("--version");
    let printed = run_tool(version, "the new `cheby`", "run the new `cheby`")?;
    let printed = String::from_utf8_lossy(&printed.stdout).trim().to_owned();
    if printed != wanted {
        return Err(format!(
            "the new `cheby` prints `{printed}`, not the release's `{wanted}`"
        ));
    }
    if cfg!(windows) {
        swap::replace(&new, &exe)?;
    } else {
        fs::rename(&new, &exe).map_err(|e| format!("cannot replace `{}`: {e}", exe.display()))?;
    }
    Ok(Outcome::Updated {
        from: current.version_line.clone(),
        to: wanted,
    })
}

/// The sum of `asset` in the text of a `SHA256SUMS` file: lines of a
/// lowercase hex sum, two spaces (or a space and `*`) and a name.
fn sum_of(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, name) = line.split_once(' ')?;
        let name = name.trim_start_matches([' ', '*']);
        (name == asset).then(|| sum.to_ascii_lowercase())
    })
}

/// The `cheby` binary in an unpacked release: `cheby-<version>-<target>/bin/cheby`,
/// in its only directory (D-2118).
fn new_binary(unpacked: &Path) -> Result<PathBuf, String> {
    let entries: Vec<PathBuf> = fs::read_dir(unpacked)
        .map_err(|e| format!("cannot read `{}`: {e}", unpacked.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    let [dir] = entries.as_slice() else {
        return Err("the release's archive does not hold one directory".to_owned());
    };
    let name = format!("cheby{}", std::env::consts::EXE_SUFFIX);
    let binary = dir.join("bin").join(&name);
    if binary.is_file() {
        Ok(binary)
    } else {
        Err(format!("the release's archive holds no `bin/{name}`"))
    }
}

/// Downloads `url` into `path` with the `curl` on `PATH`.
fn download(url: &str, path: &Path) -> Result<(), String> {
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
    .arg(path)
    .arg(url);
    run_tool(curl, "curl", &format!("download `{url}`")).map(|_| ())
}

/// Runs `command`, `name` in messages, and returns its output; a missing
/// program and a failure are tool errors that say what it was doing.
fn run_tool(mut command: Command, name: &str, doing: &str) -> Result<Output, String> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("`cheby self update` needs `{name}` on `PATH` to {doing}")
        } else {
            format!("cannot run `{name}` to {doing}: {e}")
        }
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        Err(if stderr.is_empty() {
            format!("cannot {doing}: `{name}` failed ({})", output.status)
        } else {
            format!("cannot {doing}: {stderr}")
        })
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))
}

/// A new directory beside the binary, so the final rename stays on one
/// file system, deleted on drop.
struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new(parent: &Path) -> Result<Self, String> {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{}{}-{n}", swap::WORK, std::process::id()));
        fs::create_dir(&path).map_err(|e| {
            format!(
                "cannot create `{}` to download the release: {e}",
                path.display()
            )
        })?;
        Ok(Self { path })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Channel, Current, Outcome, Request, sum_of, update};

    const TARGET: &str = "x86_64-unknown-linux-gnu";
    const OLD: &str = "cheby 0.1.0 (11111111 2026-11-30)";
    const NEW: &str = "cheby 0.2.0 (22222222 2026-12-30)";

    /// A fresh directory, deleted on drop.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "cheby-self-update-{}-{n}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(cheby_pkg::canonicalize(&dir).unwrap())
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Writes a release whose `cheby` is a script that prints `prints`
    /// into `<root>/<dir>/`, with `version.txt` holding `line`.
    fn release(root: &Path, dir: &str, line: &str, prints: &str) {
        let out = root.join(dir);
        fs::create_dir_all(&out).unwrap();
        let staging = root.join(format!("staging-{}", dir.replace('/', "-")));
        let top = format!("cheby-0.2.0-{TARGET}");
        let program = format!("{top}/bin/cheby{}", std::env::consts::EXE_SUFFIX);
        cheby_test_support::release::write_cheby(&staging.join(program), prints).unwrap();
        let asset = format!("cheby-{TARGET}.tar.gz");
        // GNU tar reads `D:\…` as a remote host's file.
        let status = Command::new("tar")
            .current_dir(&staging)
            .args(["-czf", &asset, &top])
            .status()
            .unwrap();
        fs::rename(staging.join(&asset), out.join(&asset)).unwrap();
        assert!(status.success());
        let bytes = fs::read(out.join(&asset)).unwrap();
        let sum = cheby_pkg::sha256_hex(&bytes);
        fs::write(out.join("SHA256SUMS"), format!("{sum}  {asset}\n")).unwrap();
        fs::write(out.join("version.txt"), format!("{line}\n")).unwrap();
    }

    fn installed(root: &Path) -> PathBuf {
        let bin = root.join("home/bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join(format!("cheby{}", std::env::consts::EXE_SUFFIX));
        fs::write(&exe, "old").unwrap();
        exe
    }

    fn current(channel: Option<Channel>) -> Current {
        Current {
            version_line: OLD.to_owned(),
            channel,
            target: TARGET.to_owned(),
        }
    }

    fn url(root: &Path) -> String {
        cheby_test_support::release::file_url(root)
    }

    // @decisions: D-2122
    #[test]
    fn replaces_the_binary_with_the_newest_stable_release() {
        let root = TestDir::new("stable");
        release(&root.0, "latest/download", NEW, NEW);
        let exe = installed(&root.0);
        let outcome = update(
            &current(Some(Channel::Stable)),
            &Request::default(),
            &exe,
            &url(&root.0),
        );
        assert_eq!(
            outcome,
            Ok(Outcome::Updated {
                from: OLD.to_owned(),
                to: NEW.to_owned()
            })
        );
        let output = Command::new(&exe).arg("--version").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), NEW);
        // The work directory is gone.
        let left = fs::read_dir(exe.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .find(|name| name.starts_with(super::swap::WORK));
        assert_eq!(left, None);
    }

    #[test]
    fn says_up_to_date_and_changes_nothing() {
        let root = TestDir::new("current");
        release(&root.0, "latest/download", OLD, OLD);
        let exe = installed(&root.0);
        let outcome = update(
            &current(Some(Channel::Stable)),
            &Request::default(),
            &exe,
            &url(&root.0),
        );
        assert_eq!(outcome, Ok(Outcome::UpToDate(OLD.to_owned())));
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }

    #[test]
    fn stays_on_the_nightly_channel_and_switches_with_a_flag() {
        let root = TestDir::new("nightly");
        release(&root.0, "download/nightly", NEW, NEW);
        let exe = installed(&root.0);
        let nightly = current(Some(Channel::Nightly));
        assert!(matches!(
            update(&nightly, &Request::default(), &exe, &url(&root.0)),
            Ok(Outcome::Updated { .. })
        ));
        // A stable `cheby` asks for the nightly with `--nightly`.
        let exe = installed(&root.0);
        let request = Request {
            channel: Some(Channel::Nightly),
            version: None,
        };
        assert!(matches!(
            update(
                &current(Some(Channel::Stable)),
                &request,
                &exe,
                &url(&root.0)
            ),
            Ok(Outcome::Updated { .. })
        ));
    }

    #[test]
    fn a_version_names_a_stable_release() {
        let root = TestDir::new("version");
        release(&root.0, "download/v0.2.0", NEW, NEW);
        let exe = installed(&root.0);
        let request = Request {
            channel: None,
            version: Some("0.2.0".to_owned()),
        };
        assert!(matches!(
            update(
                &current(Some(Channel::Nightly)),
                &request,
                &exe,
                &url(&root.0)
            ),
            Ok(Outcome::Updated { .. })
        ));
    }

    // @decisions: D-2122
    #[test]
    fn a_wrong_sum_leaves_the_binary() {
        let root = TestDir::new("sum");
        release(&root.0, "latest/download", NEW, NEW);
        let sums = root.0.join("latest/download/SHA256SUMS");
        let text = fs::read_to_string(&sums).unwrap();
        fs::write(
            &sums,
            format!("{}{}", "0".repeat(64), text.get(64..).unwrap()),
        )
        .unwrap();
        let exe = installed(&root.0);
        let error = update(
            &current(Some(Channel::Stable)),
            &Request::default(),
            &exe,
            &url(&root.0),
        )
        .unwrap_err();
        assert!(error.contains("does not match its sum"), "{error}");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }

    #[test]
    fn a_binary_of_another_version_leaves_the_binary() {
        let root = TestDir::new("mismatch");
        release(
            &root.0,
            "latest/download",
            NEW,
            "cheby 9.9.9 (33333333 2027-01-01)",
        );
        let exe = installed(&root.0);
        let error = update(
            &current(Some(Channel::Stable)),
            &Request::default(),
            &exe,
            &url(&root.0),
        )
        .unwrap_err();
        assert!(error.contains("not the release's"), "{error}");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }

    #[test]
    fn a_missing_release_is_a_tool_error() {
        let root = TestDir::new("missing");
        let exe = installed(&root.0);
        let error = update(
            &current(Some(Channel::Stable)),
            &Request::default(),
            &exe,
            &url(&root.0),
        )
        .unwrap_err();
        assert!(error.starts_with("cannot download"), "{error}");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    }

    // @decisions: D-2122
    #[test]
    fn a_build_from_source_does_not_update_itself() {
        let root = TestDir::new("source");
        let exe = installed(&root.0);
        let error = update(&current(None), &Request::default(), &exe, &url(&root.0)).unwrap_err();
        assert!(error.contains("built from source"), "{error}");
    }

    #[test]
    fn reads_sums_in_both_forms() {
        let sums = "aa  cheby-a.tar.gz\nBB *cheby-b.tar.gz\n";
        assert_eq!(sum_of(sums, "cheby-a.tar.gz").as_deref(), Some("aa"));
        assert_eq!(sum_of(sums, "cheby-b.tar.gz").as_deref(), Some("bb"));
        assert_eq!(sum_of(sums, "cheby-c.tar.gz"), None);
    }
}
