//! Tests `linker_*` of the embedded `lld` in `cheby build` (D-2599,
//! D-2600, D-2601): a build with an embedded `lld` writes it into the
//! cache under its hash and links with that file, and a second build
//! writes nothing. Linux and macOS: the stand-in for `lld` is a shell
//! script that runs the toolchain's `rust-lld`, written as `ld.lld` or
//! `ld64.lld`, and each links with `lld` alone (D-2759, D-2796).

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

use super::*;
use crate::cache::{BuildId, CacheLog, Store};

/// The toolchain's `rust-lld`, beside its `libLLVM`.
pub(crate) fn rust_lld() -> PathBuf {
    let out = std::process::Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let libdir = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let lld = libdir.parent().unwrap().join("bin/rust-lld");
    assert!(lld.is_file(), "{}", lld.display());
    lld
}

/// The runtime archive beside the target directory's `cheby`, as
/// `whole_tests` finds it, registered as the embedded one, so the build
/// writes it into the cache too (D-2116).
fn embed_archive() {
    let target = std::env::current_exe()
        .unwrap()
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "deps" || n == "build"))
        .and_then(Path::parent)
        .unwrap()
        .join("cheby");
    let archive = cheby_link::archive::find_archive(None, &target).unwrap();
    let bytes = std::fs::read(archive).unwrap();
    cheby_link::archive::set_embedded(Vec::leak(bytes));
}

/// What one `cheby build` of 001 into `out` does on the cache at `cache`.
fn build_001(cache: &Path, out: &Path) -> PathBuf {
    let store = Store::open(cache, BuildId([7; 16])).unwrap();
    let cache = Cache::with_store(store, CacheLog::new(None));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/001_hello_world");
    let options = BuildOptions {
        output: Some(out.to_owned()),
        ..BuildOptions::default()
    };
    let executable = match build_cached(&root, &options, &cache).unwrap() {
        BuildOutcome::Linked { executable, .. } => executable,
        BuildOutcome::CompileFailed(output) | BuildOutcome::Compiled(output) => {
            panic!("001 did not link: {}", output.render())
        }
    };
    cache.finish(false).unwrap();
    executable
}

/// The embedded `lld` is written once, as an executable under its hash
/// and the flavor's name, and the build links through that file, `lld`
/// alone, which passes `-flavor gnu` or `-flavor darwin` first (D-2754,
/// D-2759, D-2792); a second build finds it and writes nothing; a file of
/// another length is written again (D-2600).
// @decisions: D-2472
#[test]
fn linker_embedded_lld_is_written_once_and_links() {
    assert!(
        std::env::var_os(cheby_link::linker::LLD_VAR).is_none(),
        "CHEBY_LLD would take the embedded lld's place"
    );
    let dir = std::env::temp_dir().join(format!("cheby-linker-embedded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let runs = dir.join("runs");
    let script = format!(
        "#!/bin/sh\necho \"$0\" >> '{}'\nexec '{}' \"$@\"\n",
        runs.display(),
        rust_lld().display()
    );
    let zstd = ruzstd::encoding::compress_to_vec(
        script.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let hash = "0123456789abcdef0123456789abcdef";
    cheby_link::linker::set_embedded(cheby_link::linker::Embedded {
        hash,
        len: u64::try_from(script.len()).unwrap(),
        zstd: Vec::leak(zstd),
    });
    embed_archive();
    let cache = dir.join("cache");
    let written = cache
        .join("v1/linker")
        .join(hash)
        .join(cheby_link::linker::Flavor::host().file_name());

    let run = |exe: &Path| {
        let out = std::process::Command::new(exe).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "Hello, world!\n");
    };
    let count = || {
        std::fs::read_to_string(&runs)
            .unwrap_or_default()
            .lines()
            .count()
    };

    run(&build_001(&cache, &dir.join("first")));
    assert_eq!(count(), 1, "the build ran the written lld once");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), script);
    let meta = std::fs::metadata(&written).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o755);

    // A build that is not for Windows asks and fetches nothing (D-3132).
    assert!(!cache.join("v1/windows").exists());

    // A second build: the same file, untouched, and nothing left in tmp/.
    run(&build_001(&cache, &dir.join("second")));
    assert_eq!(count(), 2);
    let again = std::fs::metadata(&written).unwrap();
    assert_eq!(
        (again.ino(), again.mtime(), again.mtime_nsec()),
        (meta.ino(), meta.mtime(), meta.mtime_nsec())
    );
    assert_eq!(std::fs::read_dir(cache.join("v1/tmp")).unwrap().count(), 0);

    // Truncated: written again.
    std::fs::write(&written, b"#!/bin/sh\n").unwrap();
    run(&build_001(&cache, &dir.join("third")));
    assert_eq!(count(), 3);
    assert_eq!(std::fs::read_to_string(&written).unwrap(), script);
    let _ = std::fs::remove_dir_all(&dir);
}
