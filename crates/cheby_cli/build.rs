//! Computes the build ID (D-957) and writes `$OUT_DIR/build_id.rs`, which
//! `src/build_id.rs` includes.
//!
//! The ID is SipHash-1-3 128 with zero keys over a canonical encoding: a
//! sequence of fields, each its length in bytes (a little-endian `u64`)
//! and its bytes. The fields are a version tag; the cargo profile, the
//! target, the `debug_assertions` and `cheby_sanitize` cfgs and the runtime
//! ID (D-930, from `cheby_runtime`'s build script as
//! `DEP_CHEBY_RUNTIME_RUNTIME_ID`), each after its name; the number of
//! files; and every input file's workspace-relative path (with `/`) and
//! bytes, sorted by path. The inputs are every file under `crates/`,
//! `runtime-js/` and `std/`, `Cargo.lock` and `rust-toolchain.toml`. No absolute path,
//! modification time or directory order enters it (D-264).
//!
//! D-1116: files and directories whose names start with `.`
//! (editor and Finder droppings such as `.DS_Store`) are not inputs.
//!
//! `src/build_id.rs`'s tests include this file through `#[path]`, so the
//! hashing is tested as the build runs it. The script reads nothing under
//! `target/` or `.m*-work/`.
//!
//! It also writes the version that `cheby --version` prints (D-2117),
//! from `CHEBY_DIST_CHANNEL`, `CHEBY_DIST_COMMIT` and `CHEBY_DIST_DATE`,
//! which `cargo xtask dist` sets, and with the feature `bundled-runtime`
//! writes `$OUT_DIR/runtime_archive.rs`, the runtime archive embedded in
//! `cheby` (D-2115): the file `CHEBY_BUNDLE_RT_ARCHIVE` names, or one a
//! nested `cargo build -p cheby_rt_exe` builds. With the feature
//! `bundled-linker` it writes `$OUT_DIR/linker.rs`, the `lld` that
//! `CHEBY_BUNDLE_LLD` names, compressed with zstd, with its length and
//! hash (D-2472, D-2599). `$OUT_DIR/packs.rs` has the sums of the packs in
//! the directory that `CHEBY_BUNDLE_PACKS` names (D-3191). None of this
//! enters the build ID.

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use siphasher::sip128::{Hasher128 as _, SipHasher13};

/// The directories whose every file is an input, relative to the
/// workspace.
const INPUT_DIRS: [&str; 3] = ["crates", "runtime-js", "std"];
/// The single files that are inputs, relative to the workspace.
const INPUT_FILES: [&str; 2] = ["Cargo.lock", "rust-toolchain.toml"];
/// The encoding's version: a change of the encoding changes every ID.
const TAG: &str = "cheby-build-id-v1";

/// The build's settings that enter the ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    /// Cargo's `PROFILE`.
    pub(crate) profile: String,
    /// Cargo's `TARGET`.
    pub(crate) target: String,
    /// Whether `debug_assertions` is set.
    pub(crate) debug_assertions: bool,
    /// The `cheby_sanitize` cfg's value, empty when unset.
    pub(crate) sanitize: String,
    /// The runtime ID's 32 hex digits (D-930).
    pub(crate) runtime_id: String,
}

/// The workspace-relative paths of every input under `workspace`, with
/// `/` as the separator, sorted.
///
/// # Errors
///
/// When a directory cannot be read or an input file is missing.
pub(crate) fn input_paths(workspace: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for dir in INPUT_DIRS {
        walk(&workspace.join(dir), dir, &mut out)?;
    }
    for file in INPUT_FILES {
        if !workspace.join(file).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{}: missing", workspace.join(file).display()),
            ));
        }
        out.push(file.to_owned());
    }
    out.sort();
    Ok(out)
}

/// Adds the files under `dir`, whose relative path is `rel`, to `out`.
fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let child = format!("{rel}/{name}");
        // `metadata` follows a link, so a linked file or directory counts
        // as what it points at.
        let meta = fs::metadata(entry.path())?;
        if meta.is_dir() {
            walk(&entry.path(), &child, out)?;
        } else if meta.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

/// The build ID of the inputs under `workspace` with `settings`.
///
/// # Errors
///
/// When an input cannot be read.
pub(crate) fn compute(workspace: &Path, settings: &Settings) -> io::Result<[u8; 16]> {
    let mut h = SipHasher13::new_with_keys(0, 0);
    field(&mut h, TAG.as_bytes());
    for (name, value) in [
        ("profile", settings.profile.as_str()),
        ("target", settings.target.as_str()),
        (
            "debug_assertions",
            if settings.debug_assertions { "1" } else { "0" },
        ),
        ("cheby_sanitize", settings.sanitize.as_str()),
        ("runtime_id", settings.runtime_id.as_str()),
    ] {
        field(&mut h, name.as_bytes());
        field(&mut h, value.as_bytes());
    }
    let paths = input_paths(workspace)?;
    let count = u64::try_from(paths.len()).unwrap_or(u64::MAX);
    field(&mut h, &count.to_le_bytes());
    for rel in &paths {
        field(&mut h, rel.as_bytes());
        let bytes = fs::read(workspace.join(rel))?;
        field(&mut h, &bytes);
    }
    Ok(h.finish128().as_bytes())
}

/// Appends one length-prefixed field.
fn field(h: &mut SipHasher13, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    std::hash::Hasher::write(h, &len.to_le_bytes());
    std::hash::Hasher::write(h, bytes);
}

/// A Rust array expression of `id`'s bytes.
fn array_literal(id: &[u8; 16]) -> String {
    let bytes: Vec<String> = id.iter().map(|b| format!("0x{b:02x}")).collect();
    format!("[{}]\n", bytes.join(", "))
}

fn main() -> Result<(), Box<dyn Error>> {
    let crate_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("no CARGO_MANIFEST_DIR")?);
    let workspace = crate_dir.join("..").join("..");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("no OUT_DIR")?);
    let settings = Settings {
        profile: env::var("PROFILE")?,
        target: env::var("TARGET")?,
        debug_assertions: env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some(),
        sanitize: env::var("CARGO_CFG_CHEBY_SANITIZE").unwrap_or_default(),
        runtime_id: env::var("DEP_CHEBY_RUNTIME_RUNTIME_ID").map_err(|e| {
            format!("DEP_CHEBY_RUNTIME_RUNTIME_ID (from cheby_runtime's build script): {e}")
        })?,
    };
    for dir in INPUT_DIRS.iter().chain(&INPUT_FILES) {
        println!("cargo::rerun-if-changed=../../{dir}");
    }
    let id = compute(&workspace, &settings)?;
    fs::write(out_dir.join("build_id.rs"), array_literal(&id))?;
    version_stamp()?;
    runtime_archive(&workspace, &out_dir, &settings)?;
    bundled_linker(&out_dir, &settings.target)?;
    packs(&out_dir)?;
    Ok(())
}

/// The variables of `cargo xtask dist` that stamp a release (D-2117).
const STAMP_VARS: [&str; 3] = ["CHEBY_DIST_CHANNEL", "CHEBY_DIST_COMMIT", "CHEBY_DIST_DATE"];

/// Passes the version text and the release's channel and target to the
/// compiler as `CHEBY_VERSION`, `CHEBY_RELEASE_CHANNEL` (empty for a
/// build from source) and `CHEBY_RELEASE_TARGET` (D-2117, D-2122).
fn version_stamp() -> Result<(), Box<dyn Error>> {
    for var in STAMP_VARS {
        println!("cargo::rerun-if-env-changed={var}");
    }
    let [channel, commit, date] =
        STAMP_VARS.map(|var| env::var(var).ok().filter(|value| !value.is_empty()));
    let version = env::var("CARGO_PKG_VERSION")?;
    let (text, channel) = version_text(&version, channel, commit, date)?;
    println!("cargo::rustc-env=CHEBY_VERSION={text}");
    println!("cargo::rustc-env=CHEBY_RELEASE_CHANNEL={channel}");
    println!(
        "cargo::rustc-env=CHEBY_RELEASE_TARGET={}",
        env::var("TARGET")?
    );
    Ok(())
}

/// What `cheby --version` prints after `cheby `, and the channel, for the
/// workspace version and the stamp (D-2117): `0.1.0 (1a2b3c4d 2026-11-30)`,
/// `0.1.0-nightly.20261130 (1a2b3c4d 2026-11-30)` or `0.1.0 (dev)`.
///
/// # Errors
///
/// When only some of the stamp's variables are set, or one is malformed.
pub(crate) fn version_text(
    version: &str,
    channel: Option<String>,
    commit: Option<String>,
    date: Option<String>,
) -> Result<(String, String), String> {
    let (channel, commit, date) = match (channel, commit, date) {
        (None, None, None) => return Ok((format!("{version} (dev)"), String::new())),
        (Some(channel), Some(commit), Some(date)) => (channel, commit, date),
        _ => {
            return Err(format!(
                "{} are set together or not at all (D-2117)",
                STAMP_VARS.join(", ")
            ));
        }
    };
    let short = commit
        .get(..8)
        .filter(|_| commit.len() >= 8 && commit.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| format!("CHEBY_DIST_COMMIT is not a commit hash: `{commit}`"))?;
    let digits: String = date.chars().filter(|c| *c != '-').collect();
    let well_formed = date.len() == 10
        && digits.len() == 8
        && digits.bytes().all(|b| b.is_ascii_digit())
        && date.as_bytes().get(4) == Some(&b'-')
        && date.as_bytes().get(7) == Some(&b'-');
    if !well_formed {
        return Err(format!(
            "CHEBY_DIST_DATE is not a date as YYYY-MM-DD: `{date}`"
        ));
    }
    let full = match channel.as_str() {
        "stable" => version.to_owned(),
        "nightly" => format!("{version}-nightly.{digits}"),
        _ => {
            return Err(format!(
                "CHEBY_DIST_CHANNEL is `stable` or `nightly`, not `{channel}`"
            ));
        }
    };
    Ok((format!("{full} ({short} {date})"), channel))
}

/// Writes `$OUT_DIR/runtime_archive.rs`: `None` without the feature
/// `bundled-runtime`, and otherwise `Some(include_bytes!(…))` of the
/// runtime archive, which must define this build's runtime ID symbol
/// (D-930, D-2115).
fn runtime_archive(
    workspace: &Path,
    out_dir: &Path,
    settings: &Settings,
) -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-env-changed=CHEBY_BUNDLE_RT_ARCHIVE");
    let code = if env::var_os("CARGO_FEATURE_BUNDLED_RUNTIME").is_some() {
        let archive = match env::var_os("CHEBY_BUNDLE_RT_ARCHIVE").filter(|v| !v.is_empty()) {
            Some(path) => {
                let path = PathBuf::from(path);
                if !path.is_absolute() {
                    return Err(format!(
                        "CHEBY_BUNDLE_RT_ARCHIVE must be an absolute path, but it is `{}`",
                        path.display()
                    )
                    .into());
                }
                println!("cargo::rerun-if-changed={}", path.display());
                path
            }
            None => nested_runtime_build(workspace, out_dir, settings)?,
        };
        let bytes = fs::read(&archive).map_err(|e| {
            format!(
                "cannot read the runtime archive `{}`: {e}",
                archive.display()
            )
        })?;
        let symbol = format!("cheby_rt_id${}", settings.runtime_id);
        if !bytes
            .windows(symbol.len())
            .any(|window| window == symbol.as_bytes())
        {
            return Err(format!(
                "the runtime archive `{}` does not define `{symbol}`, so it was built from \
                 other runtime sources or settings than this `cheby` (D-930)",
                archive.display()
            )
            .into());
        }
        let copy = out_dir.join(archive_file(&settings.target));
        fs::write(&copy, &bytes)?;
        let copy = copy
            .to_str()
            .ok_or("OUT_DIR is not valid UTF-8, so include_bytes! cannot name the archive")?;
        format!("Some(include_bytes!({copy:?}))")
    } else {
        "None".to_owned()
    };
    fs::write(out_dir.join("runtime_archive.rs"), code)?;
    Ok(())
}

/// Builds `cheby_rt_exe` for this build's target and profile, with its
/// Rust flags, in a target directory of its own under `OUT_DIR`, and
/// returns the archive's path (D-2115). This is the path of
/// `cargo install --features bundled-runtime`; `cargo xtask dist` names an
/// archive it built first instead.
fn nested_runtime_build(
    workspace: &Path,
    out_dir: &Path,
    settings: &Settings,
) -> Result<PathBuf, Box<dyn Error>> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let target_dir = out_dir.join("runtime-target");
    let release = settings.profile == "release";
    let mut command = Command::new(cargo);
    command
        .current_dir(workspace)
        .args(["build", "--locked", "--package", "cheby_rt_exe", "--target"])
        .arg(&settings.target)
        .arg("--target-dir")
        .arg(&target_dir)
        // Cargo parses this script's standard output.
        .stdout(Stdio::null());
    if release {
        command.arg("--release");
    }
    // What cargo set for this script must not reach the nested build's
    // scripts: `cheby_runtime`'s hashes every `CARGO_FEATURE_*` it sees into
    // the runtime ID (D-930). `CARGO_ENCODED_RUSTFLAGS` stays, so the archive
    // gets the same Rust flags as this build, and so do `RUSTC` and the
    // jobserver.
    for (key, _) in env::vars_os() {
        let Some(key) = key.to_str() else {
            continue;
        };
        let set_for_scripts = [
            "CARGO_FEATURE_",
            "CARGO_CFG_",
            "CARGO_PKG_",
            "CARGO_MANIFEST_",
            "DEP_",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
            || [
                "OUT_DIR",
                "TARGET",
                "HOST",
                "NUM_JOBS",
                "OPT_LEVEL",
                "DEBUG",
                "PROFILE",
                "CARGO_PRIMARY_PACKAGE",
                "CARGO_CRATE_NAME",
                "CARGO_TARGET_DIR",
                "CHEBY_BUNDLE_RT_ARCHIVE",
            ]
            .contains(&key);
        if set_for_scripts {
            command.env_remove(key);
        }
    }
    let status = command
        .status()
        .map_err(|e| format!("cannot run cargo to build the runtime archive: {e}"))?;
    if !status.success() {
        return Err(format!("`cargo build -p cheby_rt_exe` failed ({status})").into());
    }
    Ok(target_dir
        .join(&settings.target)
        .join(if release { "release" } else { "debug" })
        .join(archive_file(&settings.target)))
}

/// Cargo's name for the archive on `target`.
fn archive_file(target: &str) -> &'static str {
    if target.contains("-windows-msvc") {
        "cheby_rt_exe.lib"
    } else {
        "libcheby_rt_exe.a"
    }
}

/// The variable that names the `lld` the feature `bundled-linker` embeds
/// (D-2599).
const BUNDLE_LLD_VAR: &str = "CHEBY_BUNDLE_LLD";

/// Writes `$OUT_DIR/linker.rs`: `None` without the feature
/// `bundled-linker`, and otherwise `Some(cheby_driver::EmbeddedLinker
/// {…})` with the `lld` that `CHEBY_BUNDLE_LLD` names, an executable for
/// `target`, as one zstd frame with a checksum, and the hash and length
/// of its bytes (D-2599). The frame is kept in `OUT_DIR` beside the hash
/// it was made from, so a rerun of this script for another reason does
/// not compress again.
fn bundled_linker(out_dir: &Path, target: &str) -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-env-changed={BUNDLE_LLD_VAR}");
    let code = if env::var_os("CARGO_FEATURE_BUNDLED_LINKER").is_some() {
        let path = env::var_os(BUNDLE_LLD_VAR)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                format!(
                    "the feature `bundled-linker` embeds the `lld` that {BUNDLE_LLD_VAR} names, \
                     and it is not set; `cargo xtask lld` builds the pinned one (D-2599)"
                )
            })?;
        if !path.is_absolute() {
            return Err(format!(
                "{BUNDLE_LLD_VAR} must be an absolute path, but it is `{}`",
                path.display()
            )
            .into());
        }
        println!("cargo::rerun-if-changed={}", path.display());
        let bytes = fs::read(&path)
            .map_err(|e| format!("cannot read the `lld` `{}`: {e}", path.display()))?;
        check_executable(&bytes, target)
            .map_err(|e| format!("{BUNDLE_LLD_VAR} names `{}`, which {e}", path.display()))?;
        let hash = lld_hash(&bytes);
        let frame = out_dir.join("lld.zst");
        let stamp = out_dir.join("lld.zst.hash");
        let current = fs::read_to_string(&stamp).is_ok_and(|s| s == hash) && frame.is_file();
        if !current {
            fs::write(&frame, compress_lld(&bytes)?)?;
            fs::write(&stamp, &hash)?;
        }
        let frame = frame
            .to_str()
            .ok_or("OUT_DIR is not valid UTF-8, so include_bytes! cannot name the `lld`")?;
        format!(
            "Some(cheby_driver::EmbeddedLinker {{ hash: {hash:?}, len: {}, zstd: \
             include_bytes!({frame:?}) }})",
            bytes.len()
        )
    } else {
        "None".to_owned()
    };
    fs::write(out_dir.join("linker.rs"), code)?;
    Ok(())
}

/// The variable that names the directory of the release's packs (D-3191).
const BUNDLE_PACKS_VAR: &str = "CHEBY_BUNDLE_PACKS";

/// The platforms of §13.1 and their targets.
pub(crate) const PLATFORMS: [(&str, &str); 5] = [
    ("macos-aarch64", "aarch64-apple-darwin"),
    ("linux-x86_64", "x86_64-unknown-linux-gnu"),
    ("linux-aarch64", "aarch64-unknown-linux-gnu"),
    ("windows-x86_64", "x86_64-pc-windows-msvc"),
    ("windows-aarch64", "aarch64-pc-windows-msvc"),
];

/// Writes `$OUT_DIR/packs.rs`, the packs that this `cheby` holds: none
/// without `CHEBY_BUNDLE_PACKS` ([`held_packs`]).
fn packs(out_dir: &Path) -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-env-changed={BUNDLE_PACKS_VAR}");
    let code = match env::var_os(BUNDLE_PACKS_VAR).filter(|v| !v.is_empty()) {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                return Err(format!(
                    "{BUNDLE_PACKS_VAR} must be an absolute path, but it is `{}`",
                    dir.display()
                )
                .into());
            }
            println!("cargo::rerun-if-changed={}", dir.display());
            let ids = env::var("DEP_CHEBY_RUNTIME_PLATFORM_IDS").map_err(|e| {
                format!("DEP_CHEBY_RUNTIME_PLATFORM_IDS (from cheby_runtime's build script): {e}")
            })?;
            held_packs(&dir, &ids)?
        }
        None => "&[]".to_owned(),
    };
    fs::write(out_dir.join("packs.rs"), code)?;
    Ok(())
}

/// The expression of the packs in `dir`, which `cargo xtask dist --packs`
/// writes: `SHA256SUMS` with the sum of each platform's asset, and each
/// runtime archive unpacked in `<platform>/`. All five must be there, and
/// each must define its platform's runtime ID symbol of `ids`, the pairs
/// `<target>=<ID>` that `;` joins, so that a release holds only packs of
/// its own sources (D-930, D-3183, D-3191).
///
/// # Errors
///
/// When a pack is missing or of other sources, or a file cannot be read.
pub(crate) fn held_packs(dir: &Path, ids: &str) -> Result<String, String> {
    let read = |path: &Path| fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let sums = String::from_utf8(read(&dir.join("SHA256SUMS"))?)
        .map_err(|e| format!("{}: {e}", dir.join("SHA256SUMS").display()))?;
    let mut entries = Vec::new();
    for (platform, target) in PLATFORMS {
        let start = format!("pack-{platform}-");
        let sum = sums
            .lines()
            .filter_map(|line| line.split_once("  "))
            .find(|(_, name)| name.starts_with(&start))
            .map(|(sum, _)| sum)
            .filter(|sum| sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| format!("{} has no pack for {platform}", dir.display()))?;
        let id = ids
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .find(|(name, _)| *name == target)
            .map(|(_, id)| id)
            .ok_or_else(|| format!("cheby_runtime names no runtime ID for {target}"))?;
        let archive = dir.join(platform).join(archive_file(target));
        let bytes = read(&archive)?;
        let symbol = format!("cheby_rt_id${id}");
        if !bytes
            .windows(symbol.len())
            .any(|window| window == symbol.as_bytes())
        {
            return Err(format!(
                "the runtime archive `{}` does not define `{symbol}`, so its pack was built \
                 from other sources or settings than this `cheby` (D-3191)",
                archive.display()
            ));
        }
        entries.push(format!(
            "cheby_driver::packs::Pack {{ platform: {platform:?}, sum: {sum:?}, len: {} }}",
            bytes.len()
        ));
    }
    Ok(format!("&[{}]", entries.join(", ")))
}

/// SipHash-1-3 128 with zero keys of `bytes`, as 32 lowercase hex digits:
/// the name of the embedded `lld`'s directory in the cache (D-2600).
pub(crate) fn lld_hash(bytes: &[u8]) -> String {
    let mut h = SipHasher13::new_with_keys(0, 0);
    std::hash::Hasher::write(&mut h, bytes);
    h.finish128()
        .as_bytes()
        .iter()
        .fold(String::with_capacity(32), |mut hex, b| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
            hex
        })
}

/// Whether `bytes` is an executable for `target`'s format and
/// architecture: ELF, Mach-O or PE, by its header (D-2599). The message
/// says what it is instead.
pub(crate) fn check_executable(bytes: &[u8], target: &str) -> Result<(), String> {
    let arch = target.split('-').next().unwrap_or("");
    let read = |at: usize, len: usize| bytes.get(at..at.checked_add(len)?);
    let u16_le = |at: usize| {
        read(at, 2)
            .and_then(|b| b.try_into().ok())
            .map(u16::from_le_bytes)
    };
    let u32_le = |at: usize| {
        read(at, 4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let (format, machine) = if target.contains("-apple-") {
        // MH_MAGIC_64, then CPU_TYPE_X86_64 or CPU_TYPE_ARM64.
        let machine = match arch {
            "x86_64" => 0x0100_0007,
            "aarch64" => 0x0100_000c,
            _ => return Err(format!("is for no architecture of `{target}`")),
        };
        (
            "Mach-O",
            u32_le(0) == Some(0xfeed_facf) && u32_le(4) == Some(machine),
        )
    } else if target.contains("-windows-") {
        // `MZ`, then at the offset in 0x3c `PE\0\0` and IMAGE_FILE_MACHINE_*.
        let machine = match arch {
            "x86_64" => 0x8664,
            "aarch64" => 0xaa64,
            _ => return Err(format!("is for no architecture of `{target}`")),
        };
        let pe = u32_le(0x3c).and_then(|at| usize::try_from(at).ok());
        let ok = read(0, 2) == Some(b"MZ")
            && pe.is_some_and(|at| {
                read(at, 4) == Some(b"PE\0\0")
                    && at.checked_add(4).and_then(u16_le) == Some(machine)
            });
        ("PE", ok)
    } else {
        // ELFCLASS64, ELFDATA2LSB, then EM_X86_64 or EM_AARCH64 in e_machine.
        let machine = match arch {
            "x86_64" => 62,
            "aarch64" => 183,
            _ => return Err(format!("is for no architecture of `{target}`")),
        };
        let ok = read(0, 6) == Some(b"\x7fELF\x02\x01") && u16_le(18) == Some(machine);
        ("ELF", ok)
    };
    if machine {
        Ok(())
    } else {
        Err(format!("is not a {format} executable for `{target}`"))
    }
}

/// `bytes` as one zstd frame at level 19 with a content checksum, which
/// the decoder checks (D-2599).
#[cfg(all(feature = "bundled-linker", not(test)))]
fn compress_lld(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    use std::io::Write as _;
    /// zstd's level for the embedded `lld` (D-2599).
    const LEVEL: i32 = 19;
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), LEVEL)?;
    encoder.include_checksum(true)?;
    encoder.include_contentsize(true)?;
    encoder.set_pledged_src_size(Some(u64::try_from(bytes.len())?))?;
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

/// Without the feature, and in the tests that include this script, there
/// is nothing to compress: `zstd` is the script's dependency only.
#[cfg(not(all(feature = "bundled-linker", not(test))))]
fn compress_lld(_bytes: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    Err("compressing the `lld` needs the feature `bundled-linker`".into())
}
