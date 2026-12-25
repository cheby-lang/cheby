//! `cargo xtask z3` (D-2704, D-2705): builds the pinned Z3 that `cheby
//! verify` fetches from its mirror (D-2539, D-2540), for the host, and packs
//! it as the mirror's asset.
//!
//! 1. The source is Z3's release asset `z3-<Z3_VERSION>-source.tar.gz` from
//!    GitHub, checked against [`Z3_SOURCE_SHA256`] with `cmake -E
//!    sha256sum`. `--source` names a copy that is already on disk.
//! 2. `cmake` configures Z3 in the `Release` configuration with the
//!    `z3` executable as the only target, `libz3` static, and no bindings,
//!    examples, tests, documentation, GMP or git hash ([`cmake_options`]).
//!    The C++ runtime is linked statically on Linux and Windows, where the C
//!    runtime is static too, as for `lld` (D-2598); macOS links Apple's
//!    `libc++` and needs macOS 13.3, as `cheby` does (D-2766). Linux builds it in
//!    `manylinux_2_28` in the release workflow, so it needs glibc 2.28. Z3's
//!    own build runs Python 3 at configure time. Ninja is used when it is on
//!    `PATH`. On Windows the compiler is Visual Studio's `cl` for the host's
//!    own architecture, as for `lld` (D-3188, D-3194).
//! 3. `--executable` skips the build and packs a `z3` built elsewhere. Built
//!    or given, the executable must be for the host's platform, and on
//!    Windows import no DLL of a C or C++ runtime ([`check_executable`],
//!    D-3194).
//! 4. The asset is `target/z3/z3-<version>-<platform>.tar.gz`, or under
//!    `--out`, holding `z3-<version>-<platform>/z3` (`z3.exe`) and Z3's
//!    `LICENSE.txt`, with sorted entries owned by 0, dated 0, and no time or
//!    name in the gzip header (D-2118's form). The command then runs the
//!    executable on `cheby verify`'s fixed query, which must print the
//!    pinned version and `unsat`, and prints the asset's line of
//!    `SHA256SUMS`.
//!
//! The build takes about half an hour on four cores. The release workflow
//! runs it when the mirror's release [`Z3_RELEASE`] does not exist, in a run
//! for the mirror and in a dry run, and keeps its output in GitHub's cache
//! under the hash of the files that decide it. A mirror is never replaced: a
//! later change to this file reaches users with a new version, or with
//! another build of the same one, whose release has a number at its end
//! (D-2705, D-3195).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::dist::{Entry, tarball};
use crate::lld::{host_target, status};
use crate::native_build::{Msvc, check_executable};

/// The version of Z3 the mirror holds (D-2704). `cheby` pins the same one
/// in `crates/cheby_cli/src/verify/solver.rs`, which a test checks.
pub(crate) const Z3_VERSION: &str = "5.5.0";

/// The release that holds the mirror's newest build of [`Z3_VERSION`]
/// (D-3195): `z3-<version>` for the first, and `z3-<version>-<n>` for the
/// `n`th. `cheby` pins the release it fetches from in `solver.rs`, which
/// names this one once it is published. `release.yml` reads this line and
/// the next.
pub(crate) const Z3_RELEASE: &str = "z3-5.5.0-2";

/// The platforms whose assets this build of the mirror takes unchanged from
/// the release that `cheby` pins, separated by spaces (D-3195). Empty for a
/// new version.
pub(crate) const Z3_CARRIED: &str = "macos-aarch64 linux-x86_64 linux-aarch64";

/// The SHA-256 of `z3-<Z3_VERSION>-source.tar.gz` (D-2704).
pub(crate) const Z3_SOURCE_SHA256: &str =
    "ae601820dab340a831df42f7d2f74ff13a523a2616dcec98002b0fb66db2c83d";

/// The fixed query of `cheby verify` (`crates/cheby_cli/src/verify/
/// solver.rs`): the version, then a fact and its negation.
const QUERY: &str = "(set-option :random-seed 0)
(set-option :rlimit 1000000)
(get-info :version)
(declare-const x Int)
(assert (> x 0))
(assert (< x 1))
(check-sat)
(exit)
";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Where the asset goes [default: target/z3]
    #[arg(long)]
    out: Option<PathBuf>,
    /// The source tarball, already downloaded; its SHA-256 is still checked. With
    /// `--executable` it gives the licence
    #[arg(long)]
    source: Option<PathBuf>,
    /// Pack this `z3` executable instead of building one
    #[arg(long)]
    executable: Option<PathBuf>,
    /// Parallel jobs of the build [default: `cmake`'s]
    #[arg(long, short)]
    jobs: Option<u32>,
}

/// The platform of §13.1 of a Rust target triple, as the mirror names its
/// assets (D-2705).
pub(crate) fn platform(target: &str) -> Option<&'static str> {
    match target {
        "aarch64-apple-darwin" => Some("macos-aarch64"),
        "x86_64-unknown-linux-gnu" => Some("linux-x86_64"),
        "aarch64-unknown-linux-gnu" => Some("linux-aarch64"),
        "x86_64-pc-windows-msvc" => Some("windows-x86_64"),
        "aarch64-pc-windows-msvc" => Some("windows-aarch64"),
        _ => None,
    }
}

/// The `cmake` cache entries of the pinned build for `target` (module
/// documentation), without the generator and the paths.
pub(crate) fn cmake_options(target: &str) -> Vec<String> {
    let mut options: Vec<String> = [
        "CMAKE_BUILD_TYPE=Release",
        "Z3_BUILD_LIBZ3_SHARED=OFF",
        "Z3_BUILD_TEST_EXECUTABLES=OFF",
        "Z3_ENABLE_EXAMPLE_TARGETS=OFF",
        "Z3_BUILD_DOCUMENTATION=OFF",
        "Z3_BUILD_PYTHON_BINDINGS=OFF",
        "Z3_BUILD_DOTNET_BINDINGS=OFF",
        "Z3_BUILD_JAVA_BINDINGS=OFF",
        "Z3_BUILD_JULIA_BINDINGS=OFF",
        "Z3_BUILD_GO_BINDINGS=OFF",
        "Z3_BUILD_OCAML_BINDINGS=OFF",
        "Z3_USE_LIB_GMP=OFF",
        "Z3_LINK_TIME_OPTIMIZATION=OFF",
        "Z3_INCLUDE_GIT_HASH=OFF",
        "Z3_INCLUDE_GIT_DESCRIBE=OFF",
        "Z3_ENABLE_TRACING_FOR_NON_DEBUG=OFF",
    ]
    .map(str::to_owned)
    .to_vec();
    if target.contains("-windows-") {
        // The static C runtime, as executables and `lld` get it (D-2479).
        options.extend(
            [
                "Z3_BUILD_LIBZ3_MSVC_STATIC=ON",
                "CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
            ]
            .map(str::to_owned),
        );
    } else if target.contains("-apple-") {
        // Z3 calls `std::format`, whose libc++ needs macOS 13.3 (D-2766).
        options.extend(
            [
                "CMAKE_OSX_DEPLOYMENT_TARGET=13.3",
                "CMAKE_OSX_ARCHITECTURES=arm64",
                "CMAKE_EXE_LINKER_FLAGS=-Wl,-S,-x",
            ]
            .map(str::to_owned),
        );
    } else {
        options.push("CMAKE_EXE_LINKER_FLAGS=-static-libstdc++ -static-libgcc -s".to_owned());
    }
    options
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let target = host_target(root)?;
    let platform =
        platform(&target).ok_or_else(|| format!("Z3 has no mirror for the target {target}"))?;
    let exe = format!("z3{}", std::env::consts::EXE_SUFFIX);
    let work = root.join("target").join("z3-build");
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let top = format!("z3-z3-{Z3_VERSION}");
    let src = work.join(&top);
    let (executable, licence) = if let Some(path) = &args.executable {
        let licence = src.join("LICENSE.txt");
        if !licence.is_file() {
            unpack_source(&work, args.source.as_deref(), &top)?;
        }
        (path.clone(), licence)
    } else {
        if !src.join("CMakeLists.txt").is_file() {
            unpack_source(&work, args.source.as_deref(), &top)?;
        }
        (
            build(&work, &src, &target, &exe, args.jobs)?,
            src.join("LICENSE.txt"),
        )
    };
    check_executable(&executable, &target)?;

    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("target").join("z3"));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let dir = format!("z3-{Z3_VERSION}-{platform}");
    let entries = vec![
        Entry::file(format!("{dir}/{exe}"), read(&executable)?, 0o755),
        Entry::file(format!("{dir}/LICENSE.txt"), read(&licence)?, 0o644),
    ];
    let asset = out.join(format!("{dir}.tar.gz"));
    let bytes = tarball(&dir, entries, 0)?;
    std::fs::write(&asset, &bytes).map_err(|e| format!("{}: {e}", asset.display()))?;
    check(&executable)?;
    let sum = sha256(&asset)?;
    let size = std::fs::metadata(&executable).map_or(0, |meta| meta.len());
    println!(
        "{}: {size} bytes; {}: {} bytes",
        executable.display(),
        asset.display(),
        bytes.len()
    );
    println!("{sum}  {dir}.tar.gz");
    if Z3_CARRIED.split_whitespace().any(|name| name == platform) {
        println!(
            "note: {Z3_RELEASE} takes the earlier asset for {platform}, not this one (D-3195)"
        );
    }
    Ok(())
}

/// Downloads (unless `source` names it), checks and unpacks the source
/// tarball into `work`.
fn unpack_source(work: &Path, source: Option<&Path>, top: &str) -> Result<(), String> {
    let name = format!("z3-{Z3_VERSION}-source.tar.gz");
    let tarball = if let Some(path) = source {
        std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        let path = work.join(&name);
        if !path.is_file() {
            download(&name, &path)?;
        }
        path
    };
    let sum = sha256(&tarball)?;
    if sum != Z3_SOURCE_SHA256 {
        return Err(format!(
            "{} has the SHA-256 `{sum}`, not the pinned `{Z3_SOURCE_SHA256}` (D-2704)",
            tarball.display()
        ));
    }
    // `tar` runs in the work directory with a relative name where it can:
    // GNU tar reads `D:\…` as a remote host's file.
    let name = if tarball.parent() == Some(work) {
        PathBuf::from(&name)
    } else {
        tarball
    };
    let mut tar = Command::new("tar");
    tar.current_dir(work).arg("-xzf").arg(name).arg(top);
    status(&mut tar, "tar")
}

/// Configures and builds the `z3` executable, and returns its path.
fn build(
    work: &Path,
    src: &Path,
    target: &str,
    exe: &str,
    jobs: Option<u32>,
) -> Result<PathBuf, String> {
    let msvc = Msvc::find(target)?;
    let build = work.join(format!("build-{target}"));
    let ninja = Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    let mut cmake = Command::new("cmake");
    cmake.arg("-S").arg(src).arg("-B").arg(&build);
    if ninja {
        cmake.args(["-G", "Ninja"]);
    }
    for option in cmake_options(target) {
        cmake.arg(format!("-D{option}"));
    }
    if !target.contains("-windows-") {
        let map = format!("-ffile-prefix-map={}=/z3", src.display());
        cmake.arg(format!("-DCMAKE_C_FLAGS={map}"));
        cmake.arg(format!("-DCMAKE_CXX_FLAGS={map}"));
    }
    let mut make = Command::new("cmake");
    if let Some(msvc) = &msvc {
        cmake.envs(msvc.env.iter().cloned());
        make.envs(msvc.env.iter().cloned());
        // Without Ninja the generator is Visual Studio's, which takes the
        // tools of its own installation.
        if ninja {
            cmake.args(msvc.options.iter().map(|option| format!("-D{option}")));
        }
    }
    status(&mut cmake, "cmake")?;
    make.arg("--build")
        .arg(&build)
        .args(["--target", "shell", "--config", "Release"]);
    if let Some(jobs) = jobs {
        make.args(["--parallel", &jobs.to_string()]);
    }
    status(&mut make, "cmake --build")?;
    [build.join(exe), build.join("Release").join(exe)]
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| format!("the build left no `{exe}` under {}", build.display()))
}

/// Runs `executable` on `cheby verify`'s fixed query: it must print the
/// pinned version and `unsat` (D-2707).
fn check(executable: &Path) -> Result<(), String> {
    let mut child = Command::new(executable)
        .args(["-smt2", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", executable.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write as _;
        stdin
            .write_all(QUERY.as_bytes())
            .map_err(|e| format!("cannot write to {}: {e}", executable.display()))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("cannot run {}: {e}", executable.display()))?;
    // Z3 ends its lines with `\r\n` on Windows, which `cheby verify` accepts too.
    let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let expected = format!("(:version \"{Z3_VERSION}\")\nunsat");
    if output.status.success() && text.trim() == expected {
        Ok(())
    } else {
        Err(format!(
            "{} answers `{}` to the fixed query, not `{expected}`",
            executable.display(),
            text.trim()
        ))
    }
}

/// Downloads Z3's release asset `name` to `path` with `curl`.
fn download(name: &str, path: &Path) -> Result<(), String> {
    let url = format!("https://github.com/Z3Prover/z3/releases/download/z3-{Z3_VERSION}/{name}");
    let partial = path.with_extension("partial");
    let mut curl = Command::new("curl");
    curl.args(["-fL", "--retry", "3", "-o"])
        .arg(&partial)
        .arg(&url);
    status(&mut curl, "curl")?;
    std::fs::rename(&partial, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The SHA-256 of `file`, from `cmake -E sha256sum`.
fn sha256(file: &Path) -> Result<String, String> {
    let out = Command::new("cmake")
        .args(["-E", "sha256sum"])
        .arg(file)
        .output()
        .map_err(|e| format!("cannot run cmake: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.split_whitespace().next() {
        Some(sum) if out.status.success() => Ok(sum.to_owned()),
        _ => Err(format!("cannot hash {}", file.display())),
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{Z3_CARRIED, Z3_RELEASE, Z3_VERSION, cmake_options, platform};

    /// Every platform builds the executable alone, with nothing optional,
    /// and the C++ and C runtimes static where the platform allows it
    /// (D-2704).
    // @decisions: D-2704
    #[test]
    fn z3_cmake_options() {
        for target in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
        ] {
            assert!(platform(target).is_some(), "{target}");
            let options = cmake_options(target);
            let has = |option: &str| options.iter().any(|o| o == option);
            assert!(has("Z3_BUILD_LIBZ3_SHARED=OFF"), "{target}");
            assert!(has("Z3_USE_LIB_GMP=OFF"), "{target}");
            assert!(has("Z3_INCLUDE_GIT_HASH=OFF"), "{target}");
            assert_eq!(
                options.iter().any(|o| o.contains("-static-libstdc++")),
                target.contains("-linux-"),
                "{target}"
            );
            assert_eq!(
                has("Z3_BUILD_LIBZ3_MSVC_STATIC=ON"),
                target.contains("-windows-"),
                "{target}"
            );
            assert_eq!(
                has("CMAKE_OSX_DEPLOYMENT_TARGET=13.3"),
                target.contains("-apple-"),
                "{target}"
            );
        }
        assert_eq!(platform("x86_64-apple-darwin"), None);
    }

    /// `cheby` fetches the version that the mirror holds (D-2705), from the
    /// newest build's release, or from an earlier one until the newest is
    /// published. Only an asset of an earlier one is carried over (D-3195).
    // @decisions: D-2539, D-2705, D-3195
    #[test]
    fn z3_version_matches_cheby() {
        let solver = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/cheby_cli/src/verify/solver.rs");
        let text = std::fs::read_to_string(&solver).unwrap_or_default();
        let pin = format!("pub(crate) const Z3_VERSION: &str = \"{Z3_VERSION}\";");
        assert!(
            text.contains(&pin),
            "{} does not pin {pin}",
            solver.display()
        );
        let release = text
            .lines()
            .find_map(|line| line.strip_prefix("pub(crate) const Z3_RELEASE: &str = \""))
            .and_then(|rest| rest.strip_suffix("\";"))
            .unwrap();
        let build = |release: &str| {
            let first = format!("z3-{Z3_VERSION}");
            if release == first {
                return 1;
            }
            let number = release.strip_prefix(&format!("{first}-")).unwrap();
            number.parse::<u32>().unwrap()
        };
        assert!(build(release) <= build(Z3_RELEASE));
        if build(Z3_RELEASE) == 1 {
            assert_eq!(Z3_CARRIED, "");
        }
        for name in Z3_CARRIED.split_whitespace() {
            assert!(cheby_driver::Platform::ALL.iter().any(|p| p.name() == name));
        }
    }
}
