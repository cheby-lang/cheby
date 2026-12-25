//! The compiler's build ID (D-957), computed by `build.rs` from the
//! compiler's and std's sources, `Cargo.lock`, the toolchain file, the
//! profile, the target, the cfgs that change behavior and the runtime ID
//! (D-930). It is in every key and every file header of the build cache.

use cheby_driver::cache::BuildId;

/// This `cheby`'s build ID (D-957).
pub(crate) fn build_id() -> BuildId {
    BuildId(include!(concat!(env!("OUT_DIR"), "/build_id.rs")))
}

/// The build script, whose hashing the tests below run as the build does.
#[cfg(test)]
#[path = "../build.rs"]
#[expect(
    dead_code,
    reason = "the script's `main` and its environment are the build's"
)]
mod script;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime};

    use super::script::{Settings, compute, input_paths};

    /// A fresh directory, deleted on drop.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("cheby-build-id-{}-{n}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A small workspace: the inputs in `files`, written in that order.
    fn workspace(dir: &Path, files: &[(&str, &str)]) {
        for (rel, text) in files {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
    }

    const FILES: [(&str, &str); 7] = [
        ("Cargo.lock", "# lock\n"),
        ("rust-toolchain.toml", "[toolchain]\n"),
        ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ("crates/a/src/lib.rs", "//! a\n"),
        ("crates/b/src/lib.rs", "//! b\n"),
        ("runtime-js/rt.mjs", "// rt\n"),
        ("std/core/list.cheby", "//! list\n"),
    ];

    fn settings() -> Settings {
        Settings {
            profile: "debug".to_owned(),
            target: "aarch64-apple-darwin".to_owned(),
            debug_assertions: true,
            sanitize: String::new(),
            runtime_id: "00112233445566778899aabbccddeeff".to_owned(),
        }
    }

    #[test]
    fn build_id_changes_with_the_runtime_id() {
        let dir = TestDir::new("runtime");
        workspace(&dir.0, &FILES);
        let a = compute(&dir.0, &settings()).unwrap();
        let b = compute(
            &dir.0,
            &Settings {
                runtime_id: "ffeeddccbbaa99887766554433221100".to_owned(),
                ..settings()
            },
        )
        .unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn build_id_is_the_same_for_two_copies_at_two_paths() {
        let one = TestDir::new("one");
        let two = TestDir::new("two-at-another-path");
        workspace(&one.0, &FILES);
        // The other copy is written in reverse order, with other
        // modification times, and holds a Finder file.
        let mut reversed = FILES;
        reversed.reverse();
        workspace(&two.0, &reversed);
        workspace(&two.0, &[("crates/a/.DS_Store", "finder")]);
        let past = SystemTime::now() - Duration::from_hours(48);
        for (rel, _) in FILES {
            fs::File::options()
                .write(true)
                .open(two.0.join(rel))
                .unwrap()
                .set_modified(past)
                .unwrap();
        }
        assert_eq!(input_paths(&one.0).unwrap(), input_paths(&two.0).unwrap());
        assert_eq!(
            compute(&one.0, &settings()).unwrap(),
            compute(&two.0, &settings()).unwrap()
        );
    }

    #[test]
    fn build_id_inputs_are_sorted_relative_paths() {
        let dir = TestDir::new("paths");
        workspace(&dir.0, &FILES);
        let mut expected: Vec<_> = FILES.iter().map(|(p, _)| (*p).to_owned()).collect();
        expected.sort();
        assert_eq!(input_paths(&dir.0).unwrap(), expected);
        // A workspace without the lock file is an error, not another ID.
        fs::remove_file(dir.0.join("Cargo.lock")).unwrap();
        assert!(compute(&dir.0, &settings()).is_err());
    }

    #[test]
    fn build_id_changes_with_each_input_and_setting() {
        let dir = TestDir::new("inputs");
        workspace(&dir.0, &FILES);
        let base = compute(&dir.0, &settings()).unwrap();
        let mut ids = vec![base];
        for s in [
            Settings {
                profile: "release".to_owned(),
                ..settings()
            },
            Settings {
                target: "x86_64-unknown-linux-gnu".to_owned(),
                ..settings()
            },
            Settings {
                debug_assertions: false,
                ..settings()
            },
            Settings {
                sanitize: "address".to_owned(),
                ..settings()
            },
        ] {
            ids.push(compute(&dir.0, &s).unwrap());
        }
        // A byte of a source, a file's name, a new file, and bytes moved
        // from one file to the next.
        let edits: [&[(&str, &str)]; 5] = [
            &[("crates/a/src/lib.rs", "//! A\n")],
            &[
                ("std/core/list.cheby", "//! b\n"),
                ("crates/b/src/lib.rs", "//! list\n"),
            ],
            &[("crates/b/src/new.rs", "")],
            &[("runtime-js/rt.mjs", "// RT\n")],
            &[
                ("crates/a/src/lib.rs", "//! a\n//"),
                ("crates/b/src/lib.rs", "! b\n"),
            ],
        ];
        for edit in edits {
            let copy = TestDir::new("edit");
            workspace(&copy.0, &FILES);
            workspace(&copy.0, edit);
            ids.push(compute(&copy.0, &settings()).unwrap());
        }
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n, "every change gives another ID");
        // And nothing else does: the same inputs again.
        assert_eq!(compute(&dir.0, &settings()).unwrap(), base);
    }

    #[test]
    fn build_id_of_the_real_workspace_reads_no_build_output() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let paths = input_paths(&workspace).unwrap();
        assert!(paths.iter().any(|p| p == "Cargo.lock"));
        assert!(paths.iter().any(|p| p == "crates/cheby_cli/build.rs"));
        assert!(paths.iter().any(|p| p.starts_with("std/")));
        assert!(paths.iter().any(|p| p == "runtime-js/rt.mjs"));
        assert!(
            paths.iter().all(|p| {
                let dirs = ["crates/", "runtime-js/", "std/"];
                dirs.iter().any(|dir| p.starts_with(dir)) || !p.contains('/')
            }),
            "only crates/, runtime-js/, std/ and the two root files"
        );
        assert!(
            !paths
                .iter()
                .any(|p| p.contains("/target/") || p.contains(".m3-work"))
        );
        assert_ne!(super::build_id().0, [0; 16]);
    }
}

/// The packs that a release holds (D-3191), from the build script's
/// function.
#[cfg(test)]
mod packs_tests {
    use super::script::{PLATFORMS, held_packs};

    /// A pack of each platform, whose archive defines the symbol of the ID
    /// that the release expects; a missing one and one of other sources
    /// fail the build.
    // @decisions: D-3191
    #[test]
    fn a_release_holds_five_packs_of_its_sources() {
        let dir = std::env::temp_dir().join(format!("cheby-held-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut sums = Vec::new();
        let mut ids = Vec::new();
        for (n, (platform, target)) in PLATFORMS.into_iter().enumerate() {
            std::fs::create_dir_all(dir.join(platform)).unwrap();
            let file = if target.contains("windows") {
                "cheby_rt_exe.lib"
            } else {
                "libcheby_rt_exe.a"
            };
            let archive = format!("..cheby_rt_id$id{n}..");
            std::fs::write(dir.join(platform).join(file), archive).unwrap();
            let sum = n.to_string().repeat(64);
            let short = n.to_string().repeat(16);
            sums.push(format!("{sum}  pack-{platform}-{short}.tar.gz\n"));
            ids.push(format!("{target}=id{n}"));
        }
        std::fs::write(dir.join("SHA256SUMS"), sums.concat()).unwrap();
        let code = held_packs(&dir, &ids.join(";")).unwrap();
        assert_eq!(code.matches("cheby_driver::packs::Pack {").count(), 5);
        assert!(code.contains(&format!(
            "platform: \"linux-x86_64\", sum: \"{}\", len: 19",
            "1".repeat(64)
        )));

        let other = ids.join(";").replace("darwin=id0", "darwin=id9");
        let error = held_packs(&dir, &other);
        assert!(error.unwrap_err().contains("cheby_rt_id$id9"));

        let four = sums[1..].concat();
        std::fs::write(dir.join("SHA256SUMS"), four).unwrap();
        let error = held_packs(&dir, &ids.join(";")).unwrap_err();
        assert!(error.ends_with("has no pack for macos-aarch64"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The build script's platforms are those of `cheby build --platform`.
    #[test]
    fn the_platforms_are_those_of_cheby_build() {
        let all = cheby_driver::Platform::ALL.map(|p| (p.name(), p.triple()));
        assert_eq!(all, PLATFORMS);
    }
}

/// The version text of `cheby --version` (D-2117), from the build
/// script's function.
#[cfg(test)]
mod version_tests {
    use super::script::version_text;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the stamp's variables are optional"
    )]
    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn a_build_from_source_says_dev() {
        assert_eq!(
            version_text("0.1.0", None, None, None),
            Ok(("0.1.0 (dev)".to_owned(), String::new()))
        );
    }

    #[test]
    fn a_release_shows_its_commit_and_date() {
        let commit = some("1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b");
        assert_eq!(
            version_text("0.1.0", some("stable"), commit.clone(), some("2026-11-30")),
            Ok((
                "0.1.0 (1a2b3c4d 2026-11-30)".to_owned(),
                "stable".to_owned()
            ))
        );
        assert_eq!(
            version_text("0.1.0", some("nightly"), commit, some("2026-11-30")),
            Ok((
                "0.1.0-nightly.20261130 (1a2b3c4d 2026-11-30)".to_owned(),
                "nightly".to_owned()
            ))
        );
    }

    #[test]
    fn a_partial_or_malformed_stamp_fails_the_build() {
        let commit = some("1a2b3c4d");
        assert!(version_text("0.1.0", some("stable"), None, None).is_err());
        assert!(version_text("0.1.0", some("beta"), commit.clone(), some("2026-11-30")).is_err());
        assert!(version_text("0.1.0", some("stable"), some("xyz"), some("2026-11-30")).is_err());
        assert!(version_text("0.1.0", some("stable"), commit, some("30.11.2026")).is_err());
    }
}
