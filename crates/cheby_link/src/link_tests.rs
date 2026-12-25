//! Tests `link_sweep_*` of the link directories' sweep (D-1112, on
//! D-1127's model): `sweep_dead` deletes a dead process's
//! `<prefix>-<pid>-<n>` directories and nothing else. Each test works in a
//! fresh directory of its own, never in the shared temporary directory
//! itself.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::link::{OBJECTS_PREFIX, STAGING_PREFIX, object_file, sweep_dead};

/// A fresh directory, deleted with everything in it when dropped.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cheby-link-sweep-test-{}-{n}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The pid of a process that has exited and been waited for, as
/// `cache_location_fallback_sweeps_dead_temporaries` takes one.
fn dead_pid() -> u32 {
    let mut child = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/c", "exit"])
            .spawn()
    } else {
        std::process::Command::new("true").spawn()
    }
    .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// A child process that runs until it is killed.
fn running_child() -> std::process::Child {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("ping");
        command.args(["-n", "600", "127.0.0.1"]);
        command
    } else {
        let mut command = std::process::Command::new("sleep");
        command.arg("600");
        command
    };
    command.stdout(std::process::Stdio::null()).spawn().unwrap()
}

/// Makes `link` a link to the directory `target`: on Windows a junction,
/// which needs no privilege.
fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

/// A directory `name` under `parent` with a file and a subdirectory in it,
/// as a link leaves its objects behind.
fn plant(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(path.join("sub")).unwrap();
    std::fs::write(path.join("hello_world.o"), b"object").unwrap();
    std::fs::write(path.join("sub/file"), b"x").unwrap();
    path
}

/// A dead process's objects' directory and staging directory are deleted
/// by the sweep of their own prefix.
#[test]
fn link_sweep_removes_a_dead_process_directories() {
    let dir = TestDir::new("dead");
    let dead = dead_pid();
    let objects = plant(dir.path(), &format!("{OBJECTS_PREFIX}-{dead}-0"));
    let staging = plant(dir.path(), &format!("{STAGING_PREFIX}-{dead}-3"));
    sweep_dead(dir.path(), OBJECTS_PREFIX);
    assert!(!objects.exists(), "{}", objects.display());
    assert!(staging.exists(), "another prefix's sweep keeps it");
    sweep_dead(dir.path(), STAGING_PREFIX);
    assert!(!staging.exists(), "{}", staging.display());
}

/// The sweep keeps this process's directory, a live process's, every
/// other name, a regular file, a symbolic link and its target, and the
/// other prefix's directory; a dead process's directory beside them goes,
/// so the sweep ran.
#[test]
fn link_sweep_keeps_everything_else() {
    let dir = TestDir::new("keep");
    let swept = dir.path().join("tmp");
    std::fs::create_dir(&swept).unwrap();
    let dead = dead_pid();
    let own = std::process::id();
    let mut running = running_child();
    let alive = running.id();
    let gone = plant(&swept, &format!("{OBJECTS_PREFIX}-{dead}-7"));
    let mut kept = vec![
        plant(&swept, &format!("{OBJECTS_PREFIX}-{own}-0")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-{alive}-0")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-{dead}")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-{dead}-1-2")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-x-1")),
        plant(&swept, &format!("{OBJECTS_PREFIX}--1")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-{dead}-")),
        plant(&swept, &format!("{OBJECTS_PREFIX}x-{dead}-0")),
        plant(&swept, &format!("{OBJECTS_PREFIX}-99999999999-0")),
        plant(&swept, &format!("{STAGING_PREFIX}-{dead}-0")),
    ];
    let file = swept.join(format!("{OBJECTS_PREFIX}-{dead}-5"));
    std::fs::write(&file, b"not a directory").unwrap();
    kept.push(file);
    let target = plant(dir.path(), "target");
    let link = swept.join(format!("{OBJECTS_PREFIX}-{dead}-6"));
    link_directory(&target, &link);

    sweep_dead(&swept, OBJECTS_PREFIX);
    running.kill().unwrap();
    running.wait().unwrap();

    assert!(!gone.exists(), "a dead process's directory is swept");
    for path in &kept {
        assert!(path.exists(), "{}", path.display());
    }
    assert!(
        std::fs::symlink_metadata(&link).is_ok_and(|m| !m.is_dir()),
        "the symbolic link is kept"
    );
    assert!(target.join("hello_world.o").is_file(), "its target is kept");
    assert!(target.join("sub/file").is_file(), "its target is kept");
}

/// A `parent` that is missing or cannot be read is ignored: the sweep only
/// tidies up.
#[cfg(unix)]
#[test]
fn link_sweep_ignores_an_unreadable_or_missing_parent() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TestDir::new("unreadable");
    sweep_dead(&dir.path().join("missing"), OBJECTS_PREFIX);
    sweep_dead(&dir.path().join("missing"), STAGING_PREFIX);
    let closed = dir.path().join("closed");
    std::fs::create_dir(&closed).unwrap();
    let dead = dead_pid();
    let leftover = plant(&closed, &format!("{OBJECTS_PREFIX}-{dead}-0"));
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    sweep_dead(&closed, OBJECTS_PREFIX);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: `geteuid` takes no arguments, cannot fail and touches no
    // memory of ours.
    let root = unsafe { libc::geteuid() } == 0;
    // As root the directory can be read anyway and the leftover goes;
    // otherwise nothing could be read and it stays. Either way, no panic.
    assert!(root || leftover.exists(), "{}", leftover.display());
    let file = dir.path().join("file");
    std::fs::write(&file, b"not a directory").unwrap();
    sweep_dead(&file, OBJECTS_PREFIX);
    assert!(file.is_file());
}

/// The files of the objects have names that Windows takes, a device's module
/// path and a git package's URL among them, each module another (D-3183).
#[test]
fn link_object_files_suit_every_host() {
    let names = ["aux", "std::io", "std/io", "https://host/repo::a"].map(object_file);
    assert_eq!(
        names,
        [
            "m.aux.o",
            "m.std%%%%io.o",
            "m.std%sio.o",
            "m.https%%%s%shost%srepo%%%%a.o"
        ]
    );
}

/// The archive of another platform's pack (D-3184), and the errors without
/// one.
// @decisions: D-3184
#[test]
fn link_pack_archives() {
    use crate::LinkError;
    use crate::archive::pack_archive;
    let dir = TestDir::new("packs");
    let packs = dir.path().join("packs");
    let find = |platform: &str, windows| {
        pack_archive(Some(packs.as_os_str()), platform, windows).map_err(|e| e.to_string())
    };
    let linux = packs.join("linux-aarch64/libcheby_rt_exe.a");
    let windows = packs.join("windows-x86_64/cheby_rt_exe.lib");
    for file in [&linux, &windows] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"archive").unwrap();
    }
    assert_eq!(find("linux-aarch64", false), Ok(linux));
    assert_eq!(find("windows-x86_64", true), Ok(windows));
    assert_eq!(
        find("macos-aarch64", false).unwrap_err(),
        format!(
            "`{}`, which CHEBY_PACKS names, has no runtime for `macos-aarch64`: there is no \
             `macos-aarch64/libcheby_rt_exe.a`",
            packs.display()
        )
    );
    for none in [None, Some(std::ffi::OsStr::new(""))] {
        assert_eq!(
            pack_archive(none, "windows-x86_64", true)
                .unwrap_err()
                .to_string(),
            "this `cheby` has no runtime for `windows-x86_64`; CHEBY_PACKS can name a directory \
             that holds it as `windows-x86_64/cheby_rt_exe.lib`"
        );
    }
    assert!(matches!(
        pack_archive(Some("packs".as_ref()), "linux-x86_64", false),
        Err(LinkError::RelativePacksVar(_))
    ));
}
