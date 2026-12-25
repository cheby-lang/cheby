//! Tests `swap_*` of the replacement of a running `cheby` (D-3243). They run
//! on every system; a program that runs can be deleted everywhere but on
//! Windows.

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use super::{ABANDONED, LOCK, OLD, WORK, lock, replace, sweep};

/// A fresh directory, deleted on drop.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("cheby-swap-{}-{n}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// The names in it, sorted, with one name for every old binary.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .map(|name| {
                if name.starts_with(OLD) {
                    OLD.to_owned()
                } else {
                    name
                }
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// What [`run`]'s program does: it says that it runs, and ends with its
/// input.
#[test]
#[ignore = "the program that `run` starts"]
fn swap_program() {
    std::io::stdout().write_all(b"runs\n").unwrap();
    std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
}

/// Starts `exe`, a copy of this test's executable, and waits until it runs.
fn run(exe: &Path) -> Child {
    let mut child = Command::new(exe)
        .args(["swap_program", "--ignored", "--nocapture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut seen = Vec::new();
    let out = child.stdout.as_mut().unwrap();
    while !seen.ends_with(b"runs\n") {
        let mut byte = [0];
        assert_eq!(out.read(&mut byte).unwrap(), 1, "{seen:?}");
        seen.extend(byte);
    }
    child
}

/// A `cheby` that runs is replaced, and its old file goes once it has ended.
// @decisions: D-3243
#[test]
fn swap_replaces_a_running_program() {
    let dir = TestDir::new("running");
    let exe = dir.0.join("cheby.exe");
    fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let new = dir.0.join("new");
    fs::write(&new, "new").unwrap();
    let mut child = run(&exe);
    replace(&new, &exe).unwrap();
    assert_eq!(text(&exe), "new");
    assert_eq!(dir.names(), [OLD, LOCK, "cheby.exe"]);
    sweep(&exe);
    if cfg!(windows) {
        assert_eq!(dir.names(), [OLD, LOCK, "cheby.exe"], "it still runs");
    }
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    // Windows may hold the file for a moment after the process.
    for _ in 0..100 {
        sweep(&exe);
        if dir.names() == [LOCK, "cheby.exe"] {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{:?}", dir.names());
}

/// When the new binary cannot be put in place, the old one is back.
// @decisions: D-3243
#[test]
fn swap_puts_the_old_binary_back() {
    let dir = TestDir::new("back");
    let exe = dir.0.join("cheby.exe");
    fs::write(&exe, "old").unwrap();
    let error = replace(&dir.0.join("missing"), &exe).unwrap_err();
    assert!(error.contains("cannot replace"), "{error}");
    assert_eq!(text(&exe), "old");
    assert_eq!(dir.names(), [LOCK, "cheby.exe"]);
}

/// An update that was killed between its renames leaves no `cheby`, and the
/// next one puts it there.
// @decisions: D-3243
#[test]
fn swap_repairs_a_killed_update() {
    let dir = TestDir::new("killed");
    let (exe, new) = (dir.0.join("cheby.exe"), dir.0.join("new"));
    fs::write(&new, "new").unwrap();
    replace(&new, &exe).unwrap();
    assert_eq!(text(&exe), "new");
}

/// Updates at the same time follow one another: at every moment after them
/// there is one whole `cheby`, one of the new ones.
// @decisions: D-3243
#[test]
fn swap_of_many_updates_at_once() {
    let dir = TestDir::new("many");
    let exe = dir.0.join("cheby.exe");
    fs::write(&exe, "old").unwrap();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let new = dir.0.join(format!("new-{n}"));
            fs::write(&new, format!("new {n}")).unwrap();
            let exe = &exe;
            scope.spawn(move || {
                replace(&new, exe).unwrap();
                sweep(exe);
            });
        }
    });
    assert!(text(&exe).starts_with("new "));
    sweep(&exe);
    assert_eq!(dir.names(), [LOCK, "cheby.exe"]);
}

/// The sweep leaves an update alone that holds the lock, and the directory
/// of one that may still download.
// @decisions: D-3243
#[test]
fn swap_sweep_leaves_a_running_update() {
    let dir = TestDir::new("sweep");
    let exe = dir.0.join("cheby.exe");
    let old = dir.0.join(format!("{OLD}1.exe"));
    let work = |name: &str| dir.0.join(format!("{WORK}{name}"));
    fs::write(&exe, "cheby").unwrap();
    fs::write(&old, "old").unwrap();
    fs::create_dir(work("new")).unwrap();
    fs::write(work("killed"), "").unwrap();
    let day = File::options().write(true).open(work("killed")).unwrap();
    day.set_modified(SystemTime::now() - ABANDONED - Duration::from_secs(9))
        .unwrap();
    drop(day);
    let held = lock(&dir.0).unwrap();
    sweep(&exe);
    assert!(old.exists() && work("killed").exists());
    drop(held);
    sweep(&exe);
    assert!(!old.exists() && !work("killed").exists());
    assert!(exe.exists() && work("new").exists());
}
