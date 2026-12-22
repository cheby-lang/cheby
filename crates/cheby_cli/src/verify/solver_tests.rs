//! The fetch of the solver against a mirror in a directory, with a script
//! in place of Z3 (D-2707). The real Z3 is the release workflow's to run
//! on every platform (D-2706).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Mirror, SUMS, Solver, Z3_VERSION, asset, check, locate, sum_of};

const PLATFORM: &str = "linux-x86_64";

/// A fresh directory, deleted on drop.
struct TestDir(PathBuf);

impl TestDir {
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: a failed setup fails the test"
    )]
    fn new(name: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("cheby-solver-{}-{n}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A script that reads the query and prints `version` and `answer` as Z3
/// does.
fn script(version: &str, answer: &str) -> String {
    format!(
        "#!/bin/sh\ncat > /dev/null\nprintf '(:version \"%s\")\\n%s\\n' '{version}' '{answer}'\n"
    )
}

#[expect(
    clippy::unwrap_used,
    reason = "a test helper: a failed setup fails the test"
)]
fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Writes the mirror's asset for [`PLATFORM`] into `<root>/download/z3-<version>/`,
/// with a script that answers as `version` and `answer`, and returns the
/// text of its `SHA256SUMS`.
#[expect(
    clippy::unwrap_used,
    reason = "a test helper: a failed setup fails the test"
)]
fn mirror(root: &Path, version: &str, answer: &str) -> String {
    let out = root.join(format!("download/z3-{Z3_VERSION}"));
    fs::create_dir_all(&out).unwrap();
    let staging = root.join("staging");
    let top = format!("z3-{Z3_VERSION}-{PLATFORM}");
    fs::create_dir_all(staging.join(&top)).unwrap();
    executable(&staging.join(&top).join("z3"), &script(version, answer));
    fs::write(staging.join(&top).join("LICENSE.txt"), "MIT\n").unwrap();
    let name = asset(PLATFORM);
    let status = Command::new("tar")
        .arg("-czf")
        .arg(out.join(&name))
        .arg("-C")
        .arg(&staging)
        .arg(&top)
        .status()
        .unwrap();
    assert!(status.success());
    let sum = cheby_pkg::sha256_hex(&fs::read(out.join(&name)).unwrap()).unwrap();
    format!("# the mirror\n{sum}  {name}\n")
}

fn url(root: &Path) -> String {
    format!("file://{}", root.display())
}

/// The entries of `dir`, by name, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    });
    names.sort();
    names
}

// @decisions: D-2540
#[test]
fn fetches_checks_and_keeps_the_solver() {
    let root = TestDir::new("fetch");
    let sums = mirror(&root.0, Z3_VERSION, "unsat");
    let cache = root.0.join("cache/v1/solver");
    let releases = url(&root.0);
    let source = Mirror {
        releases: &releases,
        platform: Some(PLATFORM),
        sums: &sums,
        dir: &cache,
    };
    let solver = locate(None, &source).unwrap();
    let sum = sum_of(&sums, &asset(PLATFORM)).unwrap();
    let dir = format!("z3-{Z3_VERSION}-{PLATFORM}-{}", sum.get(..16).unwrap());
    assert_eq!(solver.path, cache.join(&dir).join("z3"));
    assert!(!solver.named);
    assert_eq!(check(&solver).unwrap().version, Z3_VERSION);
    // The work directory is gone, and the licence stays beside the solver.
    assert_eq!(names(&cache), std::slice::from_ref(&dir));
    assert_eq!(
        names(&cache.join(&dir)),
        ["LICENSE.txt", "executable.sha256", "z3"]
    );
    // A second run fetches nothing: the mirror may be gone.
    fs::remove_dir_all(root.0.join("download")).unwrap();
    assert_eq!(locate(None, &source).unwrap(), solver);
}

#[test]
fn a_changed_executable_is_fetched_again() {
    let root = TestDir::new("changed");
    let sums = mirror(&root.0, Z3_VERSION, "unsat");
    let cache = root.0.join("solver");
    let releases = url(&root.0);
    let source = Mirror {
        releases: &releases,
        platform: Some(PLATFORM),
        sums: &sums,
        dir: &cache,
    };
    let solver = locate(None, &source).unwrap();
    let original = fs::read(&solver.path).unwrap();
    executable(&solver.path, "#!/bin/sh\necho changed\n");
    assert_eq!(locate(None, &source).unwrap(), solver);
    assert_eq!(fs::read(&solver.path).unwrap(), original);
}

#[test]
fn a_wrong_sum_keeps_nothing_and_runs_nothing() {
    let root = TestDir::new("sum");
    let sums = mirror(&root.0, Z3_VERSION, "unsat");
    let wrong = format!(
        "{}{}",
        "0".repeat(64),
        sums.lines().nth(1).unwrap().get(64..).unwrap()
    );
    let cache = root.0.join("solver");
    let releases = url(&root.0);
    let error = locate(
        None,
        &Mirror {
            releases: &releases,
            platform: Some(PLATFORM),
            sums: &wrong,
            dir: &cache,
        },
    )
    .unwrap_err();
    assert!(
        error.message.contains("does not match the sum"),
        "{error:?}"
    );
    assert_eq!(names(&cache), Vec::<String>::new());
}

#[test]
fn without_a_sum_or_a_mirror_nothing_is_fetched() {
    let root = TestDir::new("nosum");
    let sums = mirror(&root.0, Z3_VERSION, "unsat");
    let cache = root.0.join("solver");
    let releases = url(&root.0);
    for (platform, sums, message) in [
        (Some(PLATFORM), "", "holds no sum of Z3"),
        (Some("linux-aarch64"), sums.as_str(), "holds no sum of Z3"),
        (None, sums.as_str(), "no mirror for the platform"),
    ] {
        let error = locate(
            None,
            &Mirror {
                releases: &releases,
                platform,
                sums,
                dir: &cache,
            },
        )
        .unwrap_err();
        assert!(error.message.contains(message), "{error:?}");
        assert!(error.help.unwrap().contains("CHEBY_Z3"));
    }
    assert!(!cache.exists());
}

#[test]
fn a_missing_asset_is_a_download_error() {
    let root = TestDir::new("missing");
    let sums = mirror(&root.0, Z3_VERSION, "unsat");
    fs::remove_dir_all(root.0.join("download")).unwrap();
    let cache = root.0.join("solver");
    let releases = url(&root.0);
    let error = locate(
        None,
        &Mirror {
            releases: &releases,
            platform: Some(PLATFORM),
            sums: &sums,
            dir: &cache,
        },
    )
    .unwrap_err();
    assert!(error.message.starts_with("cannot download"), "{error:?}");
    assert_eq!(names(&cache), Vec::<String>::new());
}

// @decisions: D-2707
#[test]
fn a_named_solver_is_used_as_it_is_and_checked() {
    let root = TestDir::new("named");
    let releases = url(&root.0);
    let cache = root.0.join("solver");
    let source = Mirror {
        releases: &releases,
        platform: Some(PLATFORM),
        sums: "",
        dir: &cache,
    };
    let error = locate(Some("z3".as_ref()), &source).unwrap_err();
    assert!(
        error.message.contains("must be an absolute path"),
        "{error:?}"
    );
    let missing = root.0.join("nothing");
    let error = locate(Some(missing.as_os_str()), &source).unwrap_err();
    assert!(error.message.contains("which is no file"), "{error:?}");

    let good = root.0.join("z3-good");
    executable(
        &good,
        &script(&format!("{Z3_VERSION} - build hashcode 1"), "unsat"),
    );
    let solver = locate(Some(good.as_os_str()), &source).unwrap();
    assert_eq!(
        solver,
        Solver {
            path: good,
            named: true
        }
    );
    assert!(check(&solver).is_ok());

    for (name, text, message) in [
        ("old", script("4.8.17", "unsat"), "is Z3 4.8.17, but"),
        ("near", script(&format!("{Z3_VERSION}1"), "unsat"), "is Z3"),
        (
            "wrong",
            script(Z3_VERSION, "sat"),
            "gets a fixed query wrong",
        ),
        (
            "other",
            "#!/bin/sh\necho hello\n".to_owned(),
            "does not answer as Z3 does",
        ),
    ] {
        let path = root.0.join(name);
        executable(&path, &text);
        let error = check(&Solver { path, named: true }).unwrap_err();
        assert!(error.message.contains(message), "{name}: {error:?}");
        assert!(error.help.unwrap().contains("CHEBY_Z3"), "{name}");
    }
    assert!(!cache.exists());
}

#[test]
fn reads_sums_as_sha256sums_writes_them() {
    let sum = "ab".repeat(32);
    let name = asset(PLATFORM);
    let text = format!(
        "# {sum}  {name}\n{}  other\n{}  *{name}\n",
        "cd".repeat(32),
        sum.to_uppercase()
    );
    assert_eq!(sum_of(&text, &name), Some(sum));
    assert_eq!(sum_of(&format!("abc  {name}\n"), &name), None);
    assert_eq!(sum_of("", &name), None);
    // The pinned file is comments and well-formed lines only.
    for line in SUMS.lines().filter(|line| !line.starts_with('#')) {
        let (sum, rest) = line.split_once("  ").unwrap_or_default();
        assert!(
            sum.len() == 64 && rest.starts_with(&format!("z3-{Z3_VERSION}-")),
            "{line}"
        );
    }
}
