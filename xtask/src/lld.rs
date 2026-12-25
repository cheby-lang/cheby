//! `cargo xtask lld` (D-2603): builds the pinned `lld` that the feature
//! `bundled-linker` embeds in `cheby` (D-2472, D-2598), for the host.
//!
//! 1. The source is LLVM's release tarball
//!    `llvm-project-<LLVM_VERSION>.src.tar.xz` from GitHub, checked against
//!    [`LLVM_SHA256`] with `cmake -E sha256sum`. `--source` names a copy
//!    that is already on disk.
//! 2. Only the trees an `lld` build reads are unpacked, with `tar`.
//! 3. `cmake` configures LLVM with `lld` as its only project, the x86-64 and
//!    aarch64 targets only, in the `Release` configuration, with every
//!    optional library off, so the executable needs nothing beside the
//!    platform's C library (and, on Linux, glibc's versions of the build
//!    machine: the release builds it in `manylinux_2_28`, D-2119). The C++
//!    library is linked statically on Linux and Windows, where the C
//!    runtime is static too (D-2479), and the command fails when the
//!    executable imports a DLL of one; macOS links Apple's `libc++`, which
//!    every macOS has. The checkout's path is mapped to `/llvm-project`,
//!    and symbols are stripped at the link. It uses Ninja when `ninja` is
//!    on `PATH`, and `cmake`'s default generator otherwise. On Windows the
//!    compiler is Visual Studio's `cl`, whatever `PATH` holds: both `cmake`
//!    calls get the variables of a Visual Studio prompt, and `cmake` gets the
//!    path of each tool of the build ([`Msvc`], D-3188).
//! 4. The executable goes to `target/lld/<target>/lld` (`lld.exe`), or
//!    `--out`, beside `LICENSE.TXT`, lld's licence, which `cargo xtask
//!    dist` adds to the archive's notices.
//!
//! The build takes about an hour on four cores. The release workflow
//! keeps its output in GitHub's cache under the hash of this file, so it
//! runs again only when this file changes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The LLVM release the bundled `lld` is built from (D-2598).
pub(crate) const LLVM_VERSION: &str = "23.1.8";

/// The SHA-256 of `llvm-project-<LLVM_VERSION>.src.tar.xz` (D-2598).
pub(crate) const LLVM_SHA256: &str =
    "3c29e3e3f31b01df916fabbbf3590bb1901e6e88f96daa1891f9722a33916433";

/// The source trees an `lld` build reads: LLVM, lld, the shared `cmake`
/// modules, the vendored third-party code, libunwind's headers, which
/// lld's Mach-O port includes, and libc's, which LLVM's `cmake` requires.
const TREES: [&str; 6] = ["llvm", "lld", "cmake", "third-party", "libunwind", "libc"];

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Where the executable and its licence go [default: target/lld/TARGET]
    #[arg(long)]
    out: Option<PathBuf>,
    /// The source tarball, already downloaded; its SHA-256 is still checked
    #[arg(long)]
    source: Option<PathBuf>,
    /// Parallel jobs of the build [default: `cmake`'s]
    #[arg(long, short)]
    jobs: Option<u32>,
}

/// The `cmake` cache entries of the pinned build for `target` (module
/// documentation), without the generator and the paths.
pub(crate) fn cmake_options(target: &str) -> Vec<String> {
    let mut options: Vec<String> = [
        "CMAKE_BUILD_TYPE=Release",
        "LLVM_ENABLE_PROJECTS=lld",
        "LLVM_TARGETS_TO_BUILD=X86;AArch64",
        "LLVM_ENABLE_ASSERTIONS=OFF",
        "LLVM_ENABLE_ZLIB=OFF",
        "LLVM_ENABLE_ZSTD=OFF",
        "LLVM_ENABLE_LIBXML2=OFF",
        "LLVM_ENABLE_LIBEDIT=OFF",
        "LLVM_ENABLE_LIBPFM=OFF",
        "LLVM_ENABLE_CURL=OFF",
        "LLVM_ENABLE_HTTPLIB=OFF",
        "LLVM_ENABLE_Z3_SOLVER=OFF",
        "LLVM_ENABLE_PLUGINS=OFF",
        "LLVM_ENABLE_BINDINGS=OFF",
        "LLVM_BUILD_LLVM_DYLIB=OFF",
        "LLVM_LINK_LLVM_DYLIB=OFF",
        "LLVM_INCLUDE_TESTS=OFF",
        "LLVM_INCLUDE_BENCHMARKS=OFF",
        "LLVM_INCLUDE_EXAMPLES=OFF",
        "LLVM_INCLUDE_DOCS=OFF",
        "LLVM_INCLUDE_UTILS=OFF",
        "LLVM_BUILD_UTILS=OFF",
    ]
    .map(str::to_owned)
    .to_vec();
    if target.contains("-windows-") {
        // The static C runtime, as executables get it (D-2479).
        // Without a Visual Studio prompt's `VSINSTALLDIR`, LLVM would look
        // for the DIA SDK, which reads PDB files and which `lld` does not
        // use, in a wrong place.
        options.extend(
            [
                "CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
                "LLVM_ENABLE_DIA_SDK=OFF",
            ]
            .map(str::to_owned),
        );
    } else if target.contains("-apple-") {
        options.extend(
            [
                "CMAKE_OSX_DEPLOYMENT_TARGET=11.0",
                "CMAKE_OSX_ARCHITECTURES=arm64",
                "CMAKE_EXE_LINKER_FLAGS=-Wl,-S,-x",
            ]
            .map(str::to_owned),
        );
    } else {
        options.extend(
            [
                "LLVM_STATIC_LINK_CXX_STDLIB=ON",
                "CMAKE_EXE_LINKER_FLAGS=-s",
            ]
            .map(str::to_owned),
        );
    }
    options
}

/// The tools of Visual Studio that build `lld` on Windows (D-3188).
struct Msvc {
    /// `INCLUDE`, `LIB` and `PATH` of a Visual Studio prompt; empty inside
    /// one.
    env: Vec<(OsString, OsString)>,
    /// The `cmake` cache entries that name each tool.
    options: Vec<String>,
}

impl Msvc {
    /// The tools for `target`, found as `cc` finds them, without a prompt.
    fn find(target: &str) -> Result<Self, String> {
        let cl = find_msvc_tools::find_tool(target, "cl.exe").ok_or_else(|| {
            format!("Visual Studio's C++ tools for {target} were not found (D-3188)")
        })?;
        let env: Vec<(OsString, OsString)> = cl.env().into_iter().cloned().collect();
        let path = env
            .iter()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let options = msvc_options(target, cl.path(), &dirs)?;
        Ok(Self { env, options })
    }
}

/// The `cmake` cache entries that name every tool of a build with `cl`, by
/// path, so that no tool of another toolchain on `PATH` is taken: MinGW's
/// `cc` and `windres`, or the `link` of Git's `usr\bin`. The compiler's own
/// tools are beside it, and those of the Windows SDK are in the first of
/// `dirs` that has them.
fn msvc_options(target: &str, cl: &Path, dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let beside: &[(&str, &str)] = &[
        ("CMAKE_C_COMPILER", "cl.exe"),
        ("CMAKE_CXX_COMPILER", "cl.exe"),
        ("CMAKE_LINKER", "link.exe"),
        ("CMAKE_AR", "lib.exe"),
    ];
    // BLAKE3's x86-64 code is in MASM; its arm64 code is in C.
    let masm: &[(&str, &str)] = if target.starts_with("x86_64-") {
        &[("CMAKE_ASM_MASM_COMPILER", "ml64.exe")]
    } else {
        &[]
    };
    let sdk = [("CMAKE_RC_COMPILER", "rc.exe"), ("CMAKE_MT", "mt.exe")];
    let mut options = Vec::new();
    let mut add = |name: &str, tool: &str, path: Option<PathBuf>| {
        let path = path
            .filter(|path| path.is_file())
            .ok_or_else(|| format!("Visual Studio's `{tool}` was not found (D-3188)"))?;
        let path = path
            .to_str()
            .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))?;
        // `cmake` reads a backslash in some of these as an escape.
        options.push(format!("{name}={}", path.replace('\\', "/")));
        Ok::<(), String>(())
    };
    for (name, tool) in beside.iter().chain(masm) {
        add(name, tool, cl.parent().map(|dir| dir.join(tool)))?;
    }
    for (name, tool) in sdk {
        let found = dirs.iter().map(|dir| dir.join(tool)).find(|p| p.is_file());
        add(name, tool, found)?;
    }
    Ok(options)
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let target = host_target(root)?;
    let msvc = if target.contains("-windows-") {
        Some(Msvc::find(&target)?)
    } else {
        None
    };
    let work = root.join("target").join("lld-build");
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let src = source(&work, args)?;

    let build = work.join(format!("build-{target}"));
    let ninja = Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    let mut cmake = Command::new("cmake");
    cmake.arg("-S").arg(src.join("llvm")).arg("-B").arg(&build);
    if ninja {
        cmake.args(["-G", "Ninja"]);
    }
    for option in cmake_options(&target) {
        cmake.arg(format!("-D{option}"));
    }
    if !target.contains("-windows-") {
        let map = format!("-ffile-prefix-map={}=/llvm-project", src.display());
        cmake.arg(format!("-DCMAKE_C_FLAGS={map}"));
        cmake.arg(format!("-DCMAKE_CXX_FLAGS={map}"));
    }
    if let Some(msvc) = &msvc {
        cmake.envs(msvc.env.iter().cloned());
        // Without Ninja the generator is Visual Studio's, which takes the
        // tools of its own installation.
        if ninja {
            cmake.args(msvc.options.iter().map(|option| format!("-D{option}")));
        }
    }
    status(&mut cmake, "cmake")?;
    let mut make = Command::new("cmake");
    if let Some(msvc) = &msvc {
        make.envs(msvc.env.iter().cloned());
    }
    make.arg("--build")
        .arg(&build)
        .args(["--target", "lld", "--config", "Release"]);
    if let Some(jobs) = args.jobs {
        make.args(["--parallel", &jobs.to_string()]);
    }
    status(&mut make, "cmake --build")?;

    let exe = format!("lld{}", std::env::consts::EXE_SUFFIX);
    let executable = [
        build.join("bin").join(&exe),
        build.join("Release").join("bin").join(&exe),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| format!("the build left no `{exe}` under {}", build.display()))?;
    if msvc.is_some() {
        let bytes =
            std::fs::read(&executable).map_err(|e| format!("{}: {e}", executable.display()))?;
        crate::windows_link::report_imports(&bytes)
            .map_err(|e| format!("{}: {e} (D-2598)", executable.display()))?;
    }
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("target").join("lld").join(&target));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let lld = out.join(&exe);
    std::fs::copy(&executable, &lld).map_err(|e| format!("{}: {e}", lld.display()))?;
    let licence = out.join("LICENSE.TXT");
    std::fs::copy(src.join("lld").join("LICENSE.TXT"), &licence)
        .map_err(|e| format!("{}: {e}", licence.display()))?;
    let version = Command::new(&lld)
        .args(["-flavor", "gnu", "--version"])
        .output()
        .map_err(|e| format!("cannot run {}: {e}", lld.display()))?;
    let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    if !version.starts_with(&format!("LLD {LLVM_VERSION}")) {
        return Err(format!("{} prints `{version}`", lld.display()));
    }
    let size = std::fs::metadata(&lld).map_or(0, |meta| meta.len());
    println!("{}: {size} bytes, {version}", lld.display());
    Ok(())
}

/// The source of LLVM under `work`: `args`'s tarball or the downloaded one,
/// checked, and its [`TREES`] unpacked.
fn source(work: &Path, args: &Args) -> Result<PathBuf, String> {
    let tarball_name = format!("llvm-project-{LLVM_VERSION}.src.tar.xz");
    let tarball = if let Some(path) = &args.source {
        std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        let path = work.join(&tarball_name);
        if !path.is_file() {
            download(&tarball_name, &path)?;
        }
        path
    };
    check_sha256(&tarball)?;

    let top = format!("llvm-project-{LLVM_VERSION}.src");
    let src = work.join(&top);
    if !src.join("llvm").join("CMakeLists.txt").is_file() {
        // `tar` runs in the work directory with a relative name where it
        // can: GNU tar reads `D:\…` as a remote host's file.
        let name = if tarball.parent() == Some(work) {
            PathBuf::from(&tarball_name)
        } else {
            tarball
        };
        let mut tar = Command::new("tar");
        tar.current_dir(work).arg("-xf").arg(name);
        tar.args(TREES.map(|tree| format!("{top}/{tree}")));
        status(&mut tar, "tar")?;
    }
    Ok(src)
}

/// The host's target triple, from `rustc -vV`.
pub(crate) fn host_target(root: &Path) -> Result<String, String> {
    let out = Command::new("rustc")
        .arg("-vV")
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host:"))
        .map(|host| host.trim().to_owned())
        .ok_or_else(|| "`rustc -vV` printed no host".to_owned())
}

/// Downloads LLVM's release asset `name` to `path` with `curl`.
fn download(name: &str, path: &Path) -> Result<(), String> {
    let url = format!(
        "https://github.com/llvm/llvm-project/releases/download/llvmorg-{LLVM_VERSION}/{name}"
    );
    let partial = path.with_extension("partial");
    let mut curl = Command::new("curl");
    curl.args(["-fL", "--retry", "3", "-o"])
        .arg(&partial)
        .arg(&url);
    status(&mut curl, "curl")?;
    std::fs::rename(&partial, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Checks `tarball` against [`LLVM_SHA256`].
fn check_sha256(tarball: &Path) -> Result<(), String> {
    let out = Command::new("cmake")
        .args(["-E", "sha256sum"])
        .arg(tarball)
        .output()
        .map_err(|e| format!("cannot run cmake: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let sum = text.split_whitespace().next().unwrap_or("");
    if out.status.success() && sum == LLVM_SHA256 {
        Ok(())
    } else {
        Err(format!(
            "{} has the SHA-256 `{sum}`, not the pinned `{LLVM_SHA256}` (D-2598)",
            tarball.display()
        ))
    }
}

pub(crate) fn status(command: &mut Command, what: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|e| format!("cannot run {what}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

#[cfg(test)]
mod tests {
    use super::{cmake_options, msvc_options};

    /// Every tool of a build on Windows is Visual Studio's, by its path,
    /// although another toolchain's comes first on `PATH`, and a missing one
    /// is an error (D-3188).
    // @decisions: D-3188
    #[test]
    fn lld_msvc_options() {
        let top = std::env::temp_dir().join(format!("cheby-lld-msvc-{}", std::process::id()));
        let dir = |name: &str, tools: &[&str]| {
            let dir = top.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for tool in tools {
                std::fs::write(dir.join(tool), "").unwrap();
            }
            dir
        };
        let git = dir("git", &["link.exe", "cc.exe", "windres.exe"]);
        let vc = dir("vc", &["cl.exe", "link.exe", "lib.exe", "ml64.exe"]);
        let arm = dir("arm", &["cl.exe", "link.exe", "lib.exe"]);
        let sdk = dir("sdk", &["rc.exe", "mt.exe"]);
        let later = dir("later", &["rc.exe", "mt.exe"]);
        let dirs = [git.clone(), vc.clone(), sdk.clone(), later];
        let entry = |name: &str, dir: &std::path::Path, tool: &str| {
            let path = dir.join(tool).to_str().unwrap().replace('\\', "/");
            format!("{name}={path}")
        };

        let x86_64 = msvc_options("x86_64-pc-windows-msvc", &vc.join("cl.exe"), &dirs).unwrap();
        assert_eq!(
            x86_64,
            [
                entry("CMAKE_C_COMPILER", &vc, "cl.exe"),
                entry("CMAKE_CXX_COMPILER", &vc, "cl.exe"),
                entry("CMAKE_LINKER", &vc, "link.exe"),
                entry("CMAKE_AR", &vc, "lib.exe"),
                entry("CMAKE_ASM_MASM_COMPILER", &vc, "ml64.exe"),
                entry("CMAKE_RC_COMPILER", &sdk, "rc.exe"),
                entry("CMAKE_MT", &sdk, "mt.exe"),
            ]
        );
        let arm64 = msvc_options("aarch64-pc-windows-msvc", &arm.join("cl.exe"), &dirs).unwrap();
        assert!(!arm64.iter().any(|option| option.contains("MASM")));
        assert!(arm64.contains(&entry("CMAKE_LINKER", &arm, "link.exe")));

        let error = msvc_options("aarch64-pc-windows-msvc", &arm.join("cl.exe"), &[git]);
        assert!(error.unwrap_err().contains("`rc.exe`"));
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// Every platform builds `lld` with the two targets and nothing
    /// optional; the C++ and C runtimes are linked statically where the
    /// platform allows it (D-2598).
    #[test]
    fn lld_cmake_options() {
        for target in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
        ] {
            let options = cmake_options(target);
            let has = |option: &str| options.iter().any(|o| o == option);
            assert!(has("LLVM_ENABLE_PROJECTS=lld"), "{target}");
            assert!(has("LLVM_TARGETS_TO_BUILD=X86;AArch64"), "{target}");
            assert!(
                has("LLVM_ENABLE_ZLIB=OFF") && has("LLVM_ENABLE_ZSTD=OFF"),
                "{target}"
            );
            assert_eq!(
                has("LLVM_STATIC_LINK_CXX_STDLIB=ON"),
                target.contains("-linux-"),
                "{target}"
            );
            for option in [
                "CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
                "LLVM_ENABLE_DIA_SDK=OFF",
            ] {
                assert_eq!(has(option), target.contains("-windows-"), "{target}");
            }
        }
    }
}
