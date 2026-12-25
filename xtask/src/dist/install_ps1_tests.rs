//! `dist/install.ps1` end to end against a release on disk (D-3242), in Windows
//! PowerShell 5.1, which every Windows has, in its 32-bit form, and in
//! PowerShell 7 when it is on `PATH`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use cheby_driver::proofs::sha256_hex;
use cheby_test_support::release::{file_url, write_cheby};

use super::{Entry, asset_name, tarball};

const LINE: &str = "cheby 0.1.0 (1a2b3c4d 2026-11-30)";

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("cheby-install-{}-{n}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("home")).unwrap();
        Self(dir)
    }

    fn bin(&self) -> PathBuf {
        self.0.join("home").join(".cheby").join("bin")
    }

    fn cheby(&self) -> PathBuf {
        self.bin().join("cheby.exe")
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn target() -> String {
    format!("{}-pc-windows-msvc", std::env::consts::ARCH)
}

/// A release in `<root>/releases/<dir>/` whose `cheby` prints `line`.
fn release(root: &Path, dir: &str, line: &str) {
    let out = root.join("releases").join(dir);
    fs::create_dir_all(&out).unwrap();
    let program = out.join("cheby.exe");
    write_cheby(&program, line).unwrap();
    let top = format!("cheby-0.1.0-{}", target());
    let entry = Entry::file(
        format!("{top}/bin/cheby.exe"),
        fs::read(&program).unwrap(),
        0o755,
    );
    let bytes = tarball(&top, vec![entry], 0).unwrap();
    let asset = asset_name(&target());
    fs::write(out.join(&asset), &bytes).unwrap();
    let sums = format!("{}  {asset}\n", sha256_hex(&bytes));
    fs::write(out.join("SHA256SUMS"), sums).unwrap();
}

fn system(path: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(path)
}

/// Every `powershell.exe` and `pwsh.exe` that the tests use.
fn shells() -> Vec<PathBuf> {
    let mut shells = vec![
        system(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        system(r"SysWOW64\WindowsPowerShell\v1.0\powershell.exe"),
    ];
    shells.retain(|shell| shell.is_file());
    assert_ne!(shells, Vec::<PathBuf>::new());
    let path = std::env::var_os("PATH").unwrap_or_default();
    shells.extend(
        std::env::split_paths(&path)
            .map(|dir| dir.join("pwsh.exe"))
            .find(|shell| shell.is_file()),
    );
    shells
}

fn script() -> PathBuf {
    cheby_test_support::repo_root()
        .join("dist")
        .join("install.ps1")
}

/// `shell` with `args` in `root`'s home, with `PATH`s that lack its `bin`.
fn command(shell: &Path, root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(shell);
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass"])
        .args(args)
        .env("USERPROFILE", root.join("home"))
        .env("CHEBY_RELEASES_URL", file_url(&root.join("releases")))
        .env_remove("CHEBY_HOME")
        // PowerShell 7 names its own modules to a Windows PowerShell here.
        .env_remove("PSModulePath")
        .stdin(Stdio::null());
    command
}

fn install(shell: &Path, root: &Path, args: &[&str]) -> Output {
    let script = script();
    let mut all = vec!["-File", script.to_str().unwrap()];
    all.extend(args);
    command(shell, root, &all).output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn version(cheby: &Path) -> String {
    let out = Command::new(cheby).arg("--version").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Each PowerShell installs, and installs again over what is there.
// @decisions: D-3242
#[test]
fn install_ps1_in_each_powershell() {
    let root = TestDir::new("each");
    release(&root.0, "latest/download", LINE);
    release(&root.0, "download/nightly", "cheby nightly");
    release(&root.0, "download/v0.0.9", "cheby 0.0.9");
    for shell in shells() {
        for (args, line) in [
            (["-NoModifyPath"].as_slice(), LINE),
            (&["-NoModifyPath", "-Nightly"], "cheby nightly"),
            (&["-NoModifyPath", "-Version", "v0.0.9"], "cheby 0.0.9"),
        ] {
            let out = install(&shell, &root.0, args);
            assert!(out.status.success(), "{}: {}", shell.display(), text(&out));
            assert_eq!(version(&root.cheby()), line, "{}", shell.display());
            assert!(text(&out).contains("is not on PATH"), "{}", text(&out));
        }
        let mut names: Vec<_> = fs::read_dir(root.bin())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [".cheby-update.lock", "cheby.exe"]);
    }
}

/// As the README has it, through `Invoke-Expression`: nothing of the script
/// stays in the session, and a failure ends no session.
// @decisions: D-3242
#[test]
fn install_ps1_through_invoke_expression() {
    let root = TestDir::new("iex");
    release(&root.0, "latest/download", LINE);
    let line = format!(
        "$text = [IO.File]::ReadAllText('{}'); $env:CHEBY_RELEASES_URL += '/none'; \
         try {{ $text | Invoke-Expression }} catch {{ \"caught $_\" }}; \
         $env:CHEBY_RELEASES_URL = '{}'; & ([scriptblock]::Create($text)) -NoModifyPath; \
         \"$ErrorActionPreference, $([bool] (Get-Command Fail -ErrorAction Ignore))\"",
        script().display(),
        file_url(&root.0.join("releases")),
    );
    for shell in shells() {
        let out = command(&shell, &root.0, &["-Command", &line])
            .output()
            .unwrap();
        let text = text(&out);
        assert!(text.contains("caught error: cannot download"), "{text}");
        assert!(text.contains("Continue, False"), "{text}");
        assert_eq!(version(&root.cheby()), LINE);
        fs::remove_file(root.cheby()).unwrap();
    }
}

/// The directory is added once to the front of the user's `PATH`, whose other
/// entries stay as they are written. A copy of the script uses a key of the
/// test's own in place of the user's environment.
// @decisions: D-3242
#[test]
fn install_ps1_adds_the_directory_to_the_users_path_once() {
    let root = TestDir::new("path");
    release(&root.0, "latest/download", LINE);
    let key = format!(r"Software\cheby-install-test-{}", std::process::id());
    let copy = root.0.join("install.ps1");
    let original = fs::read_to_string(script()).unwrap();
    let changed = original.replace(
        "CreateSubKey('Environment')",
        &format!("CreateSubKey('{key}')"),
    );
    assert_ne!(original, changed);
    fs::write(&copy, changed).unwrap();
    let registry = |args: &[&str]| {
        let out = Command::new(system(r"System32\reg.exe"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let full = format!(r"HKCU\{key}");
    for shell in shells() {
        let entry = r"%USERPROFILE%\tools;C:\other";
        registry(&[
            "add",
            &full,
            "/v",
            "Path",
            "/t",
            "REG_EXPAND_SZ",
            "/d",
            entry,
            "/f",
        ]);
        for said in ["added ", "already has"] {
            let args = ["-File", copy.to_str().unwrap()];
            let out = command(&shell, &root.0, &args).output().unwrap();
            assert!(
                out.status.success() && text(&out).contains(said),
                "{}",
                text(&out)
            );
            let path = registry(&["query", &full, "/v", "Path"]);
            let expected = format!("REG_EXPAND_SZ    {};{entry}", root.bin().display());
            assert!(path.trim_end().ends_with(&expected), "{path}\n{expected}");
        }
        registry(&["delete", &full, "/f"]);
    }
}

/// A wrong sum and unknown options install nothing.
// @decisions: D-3242
#[test]
fn install_ps1_refuses() {
    let root = TestDir::new("refuses");
    release(&root.0, "latest/download", LINE);
    let sums = root.0.join("releases/latest/download/SHA256SUMS");
    let line = fs::read_to_string(&sums).unwrap();
    let (_, name) = line.split_once("  ").unwrap();
    fs::write(&sums, format!("{}  {name}", "0".repeat(64))).unwrap();
    for shell in shells() {
        for (args, message) in [
            (["-NoModifyPath"].as_slice(), "does not match its sum"),
            (&["-Nightly", "-Version", "1"], "cannot be used together"),
            (&["-Beta"], "Beta"),
        ] {
            let out = install(&shell, &root.0, args);
            assert!(!out.status.success(), "{args:?}: {}", text(&out));
            // The console's width breaks a message into lines.
            let seen: String = text(&out).split_whitespace().collect();
            let message: String = message.split_whitespace().collect();
            assert!(seen.contains(&message), "{args:?}: {}", text(&out));
            assert!(!root.cheby().exists());
        }
    }
}
