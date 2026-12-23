//! `cargo xtask dist` (D-2118): builds the release archive of the host's
//! target into `target/dist/`.
//!
//! 1. `cheby_rt_exe` with `--locked`, `--target` and the profile `dist`,
//!    and its debug info stripped by the platform's `strip`, which keeps
//!    the symbols `cc` links against.
//! 2. `cheby_cli` with the feature `bundled-runtime`, which embeds that
//!    archive (D-2115), and the stamp of D-2117: the channel, `HEAD` and the
//!    date of `HEAD` in UTC. With `--lld <file>`, the `lld` that `cargo
//!    xtask lld` built, also with `bundled-linker`, which embeds it
//!    (D-2472, D-2599, D-2603); the release workflow always passes it.
//! 3. `THIRD-PARTY-LICENSES` from `cargo about` and `dist/about.toml`,
//!    and, with `--lld`, lld's licence after them.
//! 4. `cheby-<target>.tar.gz`, holding `cheby-<version>-<target>/` with
//!    `bin/cheby`, the licences, the notices and the README: sorted
//!    entries, owned by user and group 0, dated by the commit, and a gzip
//!    header without a time or a name. `version.txt` beside it holds what
//!    the new `cheby --version` prints (D-2114).
//!
//! Both builds get Rust flags and C flags that map the checkout to
//! `/cheby`, `CARGO_HOME` to `/cargo` and the toolchain's
//! `lib/rustlib/src/rust` to `/rustc/<commit-hash>`, so no path of this
//! machine reaches `cheby` or an executable it links (D-1162, D-1174,
//! D-2118). `RUSTFLAGS` from the environment is kept, before them.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The targets that have releases (D-2114, D-892).
const TARGETS: [&str; 3] = [
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
];

/// The files of the checkout that each archive holds beside `bin/cheby`.
const DOCS: [&str; 3] = ["LICENSE-APACHE", "LICENSE-MIT", "README.md"];

/// The release channel (D-2117).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }
}

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The channel the release is stamped with
    #[arg(long, value_enum, default_value_t = Channel::Stable)]
    channel: Channel,
    /// The `lld` to embed, as `cargo xtask lld` writes it, with its
    /// `LICENSE.TXT` beside it (D-2599, D-2603)
    #[arg(long)]
    lld: Option<PathBuf>,
}

/// What the build needs to know about the toolchain and the commit.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Context {
    target: String,
    rustc_commit: String,
    sysroot: PathBuf,
    cargo_home: PathBuf,
    commit: String,
    /// `YYYY-MM-DD`, in UTC.
    date: String,
    /// Seconds since 1970, the archive entries' time.
    time: u64,
    version: String,
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let context = context(root)?;
    if !TARGETS.contains(&context.target.as_str()) {
        return Err(format!(
            "releases are built for {}, not for this host's `{}` (D-2114)",
            TARGETS.join(", "),
            context.target
        ));
    }
    let dirty = git(root, &["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        eprintln!("note: the working tree has changes; the release is stamped with HEAD");
    }
    let out = root.join("target/dist");
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let env = build_env(root, &context);

    // 1. The runtime archive, stripped of its debug info.
    cargo_build(root, &context, &env, &["--package", "cheby_rt_exe"])?;
    let built = root
        .join("target")
        .join(&context.target)
        .join("dist")
        .join("libcheby_rt_exe.a");
    let archive = out.join("libcheby_rt_exe.a");
    fs::copy(&built, &archive).map_err(|e| format!("{}: {e}", built.display()))?;
    strip_debug_info(&archive, &context.target)?;

    // 2. `cheby` with the archive and the stamp.
    let mut cheby_env = env;
    cheby_env.push(("CHEBY_BUNDLE_RT_ARCHIVE".to_owned(), path_text(&archive)?));
    cheby_env.push((
        "CHEBY_DIST_CHANNEL".to_owned(),
        args.channel.name().to_owned(),
    ));
    cheby_env.push(("CHEBY_DIST_COMMIT".to_owned(), context.commit.clone()));
    cheby_env.push(("CHEBY_DIST_DATE".to_owned(), context.date.clone()));
    let lld = bundled_lld(args, &mut cheby_env)?;
    let features = if lld.is_some() {
        "bundled-runtime,bundled-linker"
    } else {
        "bundled-runtime"
    };
    cargo_build(
        root,
        &context,
        &cheby_env,
        &["--package", "cheby_cli", "--features", features],
    )?;
    let cheby = root
        .join("target")
        .join(&context.target)
        .join("dist")
        .join("cheby");
    let version_line = version_of(&cheby)?;
    let short = context.commit.get(..8).unwrap_or(&context.commit);
    if !version_line.contains(short)
        || !release_version(&version_line)?.starts_with(&context.version)
    {
        return Err(format!(
            "the new `cheby` prints `{version_line}`, without the commit {short}"
        ));
    }

    // 3. The notices.
    let notices = out.join("THIRD-PARTY-LICENSES");
    third_party_notices(root, &context, &notices)?;
    if let Some(lld) = &lld {
        append_lld_licence(lld, &notices)?;
    }

    // 4. The archive.
    let top = format!(
        "cheby-{}-{}",
        release_version(&version_line)?,
        context.target
    );
    let mut entries = vec![Entry::file(
        format!("{top}/bin/cheby"),
        read(&cheby)?,
        0o755,
    )];
    for doc in DOCS {
        entries.push(Entry::file(
            format!("{top}/{doc}"),
            read(&root.join(doc))?,
            0o644,
        ));
    }
    entries.push(Entry::file(
        format!("{top}/THIRD-PARTY-LICENSES"),
        read(&notices)?,
        0o644,
    ));
    let bytes = tarball(&top, entries, context.time)?;
    let path = out.join(asset_name(&context.target));
    fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let version = out.join("version.txt");
    fs::write(&version, format!("{version_line}\n"))
        .map_err(|e| format!("{}: {e}", version.display()))?;
    println!(
        "{}: {} bytes, {version_line}",
        path.strip_prefix(root).unwrap_or(&path).display(),
        bytes.len()
    );
    Ok(())
}

/// The archive's name on a release, which holds no version, so that
/// `releases/latest/download/<name>` is always the newest one (D-2114).
fn asset_name(target: &str) -> String {
    format!("cheby-{target}.tar.gz")
}

/// The version in `cheby <version> (<commit> <date>)`.
fn release_version(line: &str) -> Result<&str, String> {
    line.strip_prefix("cheby ")
        .and_then(|rest| rest.split(' ').next())
        .filter(|version| !version.is_empty())
        .ok_or_else(|| format!("`cheby --version` printed `{line}`"))
}

fn context(root: &Path) -> Result<Context, String> {
    let verbose = output(Command::new("rustc").arg("-vV").current_dir(root))?;
    let field = |name: &str| {
        verbose
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|value| value.trim().to_owned())
            .ok_or_else(|| format!("`rustc -vV` printed no `{name}`"))
    };
    let target = field("host:")?;
    let rustc_commit = field("commit-hash:")?;
    let sysroot = PathBuf::from(
        output(
            Command::new("rustc")
                .args(["--print", "sysroot"])
                .current_dir(root),
        )?
        .trim(),
    );
    let cargo_home = match std::env::var_os("CARGO_HOME").filter(|home| !home.is_empty()) {
        Some(home) => PathBuf::from(home),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or("neither CARGO_HOME nor HOME is set")?)
                .join(".cargo")
        }
    };
    let commit = git(root, &["rev-parse", "HEAD"])?.trim().to_owned();
    let time = git(root, &["show", "-s", "--format=%ct", "HEAD"])?;
    let time: u64 = time
        .trim()
        .parse()
        .map_err(|e| format!("the commit's time `{}`: {e}", time.trim()))?;
    let mut date = Command::new("git");
    date.args([
        "show",
        "-s",
        "--format=%cd",
        "--date=format-local:%Y-%m-%d",
        "HEAD",
    ])
    .env("TZ", "UTC")
    .current_dir(root);
    let date = output(&mut date)?.trim().to_owned();
    let metadata = output(
        Command::new("cargo")
            .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
            .current_dir(root),
    )?;
    let metadata: serde_json::Value =
        serde_json::from_str(&metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let version = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .and_then(|packages| {
            packages
                .iter()
                .find(|package| {
                    package.get("name").and_then(serde_json::Value::as_str) == Some("cheby_cli")
                })
                .and_then(|package| package.get("version"))
                .and_then(serde_json::Value::as_str)
        })
        .ok_or("cargo metadata names no version of cheby_cli")?
        .to_owned();
    Ok(Context {
        target,
        rustc_commit,
        sysroot,
        cargo_home,
        commit,
        date,
        time,
        version,
    })
}

/// The environment of both builds: the remapping in Rust and C flags, and
/// deterministic archives on macOS.
fn build_env(root: &Path, context: &Context) -> Vec<(String, String)> {
    let maps = path_maps(root, context);
    let mut rust: Vec<String> = std::env::var("RUSTFLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    rust.extend(
        maps.iter()
            .map(|(from, to)| format!("--remap-path-prefix={from}={to}")),
    );
    let c: Vec<String> = maps
        .iter()
        .map(|(from, to)| format!("-ffile-prefix-map={from}={to}"))
        .collect();
    vec![
        ("CARGO_ENCODED_RUSTFLAGS".to_owned(), rust.join("\u{1f}")),
        ("CFLAGS".to_owned(), c.join(" ")),
        // Apple's `ar`, `ranlib` and `strip` write zero dates.
        ("ZERO_AR_DATE".to_owned(), "1".to_owned()),
    ]
}

/// The prefixes D-2118 maps, from the machine's to the release's.
fn path_maps(root: &Path, context: &Context) -> Vec<(String, String)> {
    vec![
        (root.display().to_string(), "/cheby".to_owned()),
        (
            context.cargo_home.display().to_string(),
            "/cargo".to_owned(),
        ),
        (
            rust_sources(&context.sysroot).display().to_string(),
            format!("/rustc/{}", context.rustc_commit),
        ),
    ]
}

/// The toolchain's sources of Rust under `sysroot`, joined one name at a
/// time so the separators are the platform's.
fn rust_sources(sysroot: &Path) -> PathBuf {
    ["lib", "rustlib", "src", "rust"]
        .iter()
        .fold(sysroot.to_path_buf(), |path, name| path.join(name))
}

fn cargo_build(
    root: &Path,
    context: &Context,
    env: &[(String, String)],
    args: &[&str],
) -> Result<(), String> {
    let mut command = Command::new("cargo");
    command
        .args([
            "build",
            "--locked",
            "--profile",
            "dist",
            "--target",
            &context.target,
        ])
        .args(args)
        .current_dir(root)
        .env_remove("RUSTFLAGS");
    for (key, value) in env {
        command.env(key, value);
    }
    let status = command
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "`cargo build {}` failed ({status})",
            args.join(" ")
        ))
    }
}

/// Strips the archive's debug info in place, keeping its symbols.
fn strip_debug_info(archive: &Path, target: &str) -> Result<(), String> {
    let mut strip = Command::new("strip");
    if target.ends_with("-apple-darwin") {
        strip.arg("-S").env("ZERO_AR_DATE", "1");
    } else {
        strip.args(["--strip-debug", "--enable-deterministic-archives"]);
    }
    strip.arg(archive);
    let status = strip
        .status()
        .map_err(|e| format!("cannot run `strip`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "`strip` failed on {} ({status})",
            archive.display()
        ))
    }
}

/// Writes `THIRD-PARTY-LICENSES` with `cargo about` for `cheby_cli` with
/// `bundled-runtime`, whose dependencies include the runtime archive's.
fn third_party_notices(root: &Path, context: &Context, path: &Path) -> Result<(), String> {
    let mut about = Command::new("cargo");
    about
        .args(["about", "generate", "--locked", "--fail"])
        .args(["--manifest-path", "crates/cheby_cli/Cargo.toml"])
        .args(["--features", "bundled-runtime"])
        .args(["--target", &context.target])
        .args(["--config", "dist/about.toml", "--output-file"])
        .arg(path)
        .arg("dist/about.hbs")
        .current_dir(root);
    let status = about
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "`cargo about generate` failed ({status}); install it with \
             `cargo install cargo-about --locked`"
        ))
    }
}

/// The `lld` that `--lld` names, made absolute and passed to the build
/// script in `CHEBY_BUNDLE_LLD` (D-2599, D-2603); without it, `cheby`
/// embeds no linker.
fn bundled_lld(args: &Args, env: &mut Vec<(String, String)>) -> Result<Option<PathBuf>, String> {
    let Some(path) = &args.lld else {
        eprintln!(
            "note: no --lld, so this `cheby` embeds no linker; `cargo xtask lld` builds it (D-2603)"
        );
        return Ok(None);
    };
    let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    env.push(("CHEBY_BUNDLE_LLD".to_owned(), path_text(&path)?));
    Ok(Some(path))
}

/// Appends lld's licence, `LICENSE.TXT` beside `lld`, to the notices:
/// `cheby` holds the executable (D-2599, D-2603).
fn append_lld_licence(lld: &Path, notices: &Path) -> Result<(), String> {
    let licence = lld.with_file_name("LICENSE.TXT");
    let text = fs::read_to_string(&licence).map_err(|e| {
        format!(
            "{}: {e}; `cargo xtask lld` writes it beside `lld`",
            licence.display()
        )
    })?;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(notices)
        .map_err(|e| format!("{}: {e}", notices.display()))?;
    write!(
        file,
        "{rule}\nlld {version}, from LLVM {version}, embedded in `cheby` as its linker\n\n{text}\n",
        rule = "=".repeat(80),
        version = crate::lld::LLVM_VERSION,
    )
    .map_err(|e| format!("{}: {e}", notices.display()))
}

/// The first line `cheby --version` prints.
fn version_of(cheby: &Path) -> Result<String, String> {
    let printed = output(Command::new(cheby).arg("--version"))?;
    Ok(printed.lines().next().unwrap_or("").trim().to_owned())
}

/// One file of the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    path: String,
    bytes: Vec<u8>,
    mode: u32,
}

impl Entry {
    pub(crate) fn file(path: String, bytes: Vec<u8>, mode: u32) -> Self {
        Self { path, bytes, mode }
    }
}

/// The gzipped tar archive of `entries` under the directory `top`, with
/// every directory on their paths: sorted by path, owned by 0, dated
/// `time`, with no time or name in the gzip header (D-2118).
pub(crate) fn tarball(top: &str, mut entries: Vec<Entry>, time: u64) -> Result<Vec<u8>, String> {
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let mut dirs = std::collections::BTreeSet::new();
    dirs.insert(format!("{top}/"));
    for entry in &entries {
        let mut path = entry.path.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            dirs.insert(format!("{parent}/"));
            path = parent;
        }
    }
    let gzip = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::best());
    let mut builder = tar::Builder::new(gzip);
    let header = |size: u64, mode: u32, kind: tar::EntryType| {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(time);
        header
    };
    let io = |e: std::io::Error| format!("cannot write the archive: {e}");
    for dir in &dirs {
        let mut header = header(0, 0o755, tar::EntryType::Directory);
        builder
            .append_data(&mut header, dir, std::io::empty())
            .map_err(io)?;
    }
    for entry in &entries {
        let size = u64::try_from(entry.bytes.len()).map_err(|e| e.to_string())?;
        let mut header = header(size, entry.mode, tar::EntryType::Regular);
        builder
            .append_data(&mut header, &entry.path, entry.bytes.as_slice())
            .map_err(io)?;
    }
    let mut gzip = builder.into_inner().map_err(io)?;
    gzip.flush().map_err(io)?;
    gzip.finish().map_err(io)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn path_text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    output(Command::new("git").args(args).current_dir(root))
}

/// The standard output of `command`, which must succeed.
fn output(command: &mut Command) -> Result<String, String> {
    let shown = format!("{command:?}");
    let out = command
        .output()
        .map_err(|e| format!("cannot run {shown}: {e}"))?;
    if out.status.success() {
        String::from_utf8(out.stdout).map_err(|e| format!("{shown}: {e}"))
    } else {
        Err(format!(
            "{shown} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::path::{Path, PathBuf};

    use super::{Context, Entry, path_maps, release_version, tarball};

    fn entries() -> Vec<Entry> {
        vec![
            Entry::file("top/README.md".to_owned(), b"read me".to_vec(), 0o644),
            Entry::file("top/bin/cheby".to_owned(), b"binary".to_vec(), 0o755),
        ]
    }

    // @decisions: D-2118
    #[test]
    fn the_archive_is_the_same_bytes_every_time() {
        let one = tarball("top", entries(), 1_764_460_800).unwrap();
        let mut reversed = entries();
        reversed.reverse();
        let two = tarball("top", reversed, 1_764_460_800).unwrap();
        assert_eq!(one, two);
        // No time in the gzip header: bytes 4..8 are zero.
        assert_eq!(one.get(4..8), Some([0, 0, 0, 0].as_slice()));
    }

    // @decisions: D-2118
    #[test]
    fn the_archive_lists_directories_then_files_owned_by_0() {
        let bytes = tarball("top", entries(), 1_764_460_800).unwrap();
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
        let mut seen = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let header = entry.header().clone();
            assert_eq!(header.uid().unwrap(), 0);
            assert_eq!(header.gid().unwrap(), 0);
            assert_eq!(header.mtime().unwrap(), 1_764_460_800);
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            seen.push((
                entry.path().unwrap().display().to_string(),
                header.mode().unwrap(),
                text,
            ));
        }
        let expected = [
            ("top/", 0o755, ""),
            ("top/bin/", 0o755, ""),
            ("top/README.md", 0o644, "read me"),
            ("top/bin/cheby", 0o755, "binary"),
        ];
        let expected: Vec<_> = expected
            .iter()
            .map(|(path, mode, text)| ((*path).to_owned(), *mode, (*text).to_owned()))
            .collect();
        assert_eq!(seen, expected);
    }

    // @decisions: D-2118
    #[test]
    fn maps_the_checkout_the_cargo_home_and_the_sources_of_rust() {
        let context = Context {
            target: "aarch64-apple-darwin".to_owned(),
            rustc_commit: "abc".to_owned(),
            sysroot: PathBuf::from("/home/me/.rustup/toolchains/1.100"),
            cargo_home: PathBuf::from("/home/me/.cargo"),
            commit: "0".repeat(40),
            date: "2026-11-30".to_owned(),
            time: 0,
            version: "0.1.0".to_owned(),
        };
        let maps = path_maps(Path::new("/work/cheby"), &context);
        assert_eq!(
            maps,
            [
                ("/work/cheby".to_owned(), "/cheby".to_owned()),
                ("/home/me/.cargo".to_owned(), "/cargo".to_owned()),
                (
                    super::rust_sources(Path::new("/home/me/.rustup/toolchains/1.100"))
                        .display()
                        .to_string(),
                    "/rustc/abc".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn reads_the_version_of_a_version_line() {
        assert_eq!(
            release_version("cheby 0.1.0-nightly.20261130 (1a2b3c4d 2026-11-30)"),
            Ok("0.1.0-nightly.20261130")
        );
        assert!(release_version("rustc 1.0").is_err());
    }
}

/// `dist/install.sh` end to end against a release on disk (D-2121).
#[cfg(all(
    test,
    unix,
    any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64"))
))]
mod install_tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Entry, asset_name, tarball};

    const LINE: &str = "cheby 0.1.0 (1a2b3c4d 2026-11-30)";

    fn target() -> String {
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "x86_64"
        };
        let os = if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-gnu"
        };
        format!("{arch}-{os}")
    }

    struct TestDir(PathBuf);

    impl TestDir {
        #[expect(
            clippy::unwrap_used,
            reason = "a test helper: a failed setup fails the test"
        )]
        fn new(name: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("cheby-install-{}-{n}-{name}", std::process::id()));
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

    /// A release in `<root>/releases/<dir>/` whose `cheby` prints `LINE`.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: a failed setup fails the test"
    )]
    fn release(root: &Path, dir: &str) {
        let out = root.join("releases").join(dir);
        fs::create_dir_all(&out).unwrap();
        let top = format!("cheby-0.1.0-{}", target());
        let script = format!("#!/bin/sh\necho '{LINE}'\n").into_bytes();
        let bytes = tarball(
            &top,
            vec![Entry::file(format!("{top}/bin/cheby"), script, 0o755)],
            0,
        )
        .unwrap();
        let asset = asset_name(&target());
        fs::write(out.join(&asset), bytes).unwrap();
        let sum = Command::new("shasum")
            .args(["-a", "256"])
            .arg(out.join(&asset))
            .output()
            .unwrap();
        let sum = String::from_utf8(sum.stdout).unwrap();
        let sum = sum.split_whitespace().next().unwrap();
        fs::write(out.join("SHA256SUMS"), format!("{sum}  {asset}\n")).unwrap();
    }

    fn install(root: &Path, args: &[&str]) -> Output {
        install_on(root, args, "/usr/bin:/bin:/usr/sbin:/sbin")
    }

    /// [`install`] with `PATH`.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: a failed run fails the test"
    )]
    fn install_on(root: &Path, args: &[&str], path: &str) -> Output {
        let script = cheby_test_support::repo_root().join("dist/install.sh");
        Command::new("sh")
            .arg(script)
            .args(args)
            .env_clear()
            .env("HOME", root.join("home"))
            .env("SHELL", "/bin/zsh")
            .env("PATH", path)
            .env("TMPDIR", root)
            .env(
                "CHEBY_RELEASES_URL",
                format!("file://{}/releases", root.display()),
            )
            .output()
            .unwrap()
    }

    fn text(output: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }

    // @decisions: D-2114
    #[test]
    fn installs_into_cheby_home_and_adds_it_to_path_once() {
        let root = TestDir::new("stable");
        release(&root.0, "latest/download");
        fs::create_dir_all(root.0.join("home")).unwrap();
        let first = install(&root.0, &[]);
        assert!(first.status.success(), "{}", text(&first));
        let bin = root.0.join("home/.cheby/bin/cheby");
        let version = Command::new(&bin).arg("--version").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), LINE);
        let second = install(&root.0, &[]);
        assert!(second.status.success(), "{}", text(&second));
        let zshrc = fs::read_to_string(root.0.join("home/.zshrc")).unwrap();
        assert_eq!(zshrc.matches(".cheby/bin").count(), 1, "{zshrc}");
    }

    #[test]
    fn no_modify_path_leaves_the_startup_file() {
        let root = TestDir::new("no-path");
        release(&root.0, "download/nightly");
        fs::create_dir_all(root.0.join("home")).unwrap();
        let output = install(&root.0, &["--nightly", "--no-modify-path"]);
        assert!(output.status.success(), "{}", text(&output));
        assert!(root.0.join("home/.cheby/bin/cheby").is_file());
        assert!(!root.0.join("home/.zshrc").exists());
    }

    // @decisions: D-2114
    #[test]
    fn a_version_reads_its_release() {
        let root = TestDir::new("version");
        release(&root.0, "download/v0.1.0");
        fs::create_dir_all(root.0.join("home")).unwrap();
        let output = install(&root.0, &["--version", "v0.1.0", "--no-modify-path"]);
        assert!(output.status.success(), "{}", text(&output));
    }

    // @decisions: D-2114
    #[test]
    fn a_wrong_sum_installs_nothing() {
        let root = TestDir::new("sum");
        release(&root.0, "latest/download");
        let sums = root.0.join("releases/latest/download/SHA256SUMS");
        let line = fs::read_to_string(&sums).unwrap();
        let (_, name) = line.split_once("  ").unwrap();
        fs::write(&sums, format!("{}  {name}", "0".repeat(64))).unwrap();
        fs::create_dir_all(root.0.join("home")).unwrap();
        let output = install(&root.0, &["--no-modify-path"]);
        assert!(!output.status.success());
        assert!(
            text(&output).contains("does not match its sum"),
            "{}",
            text(&output)
        );
        assert!(!root.0.join("home/.cheby/bin/cheby").exists());
    }

    /// D-2767: a glibc older than 2.36 is refused before anything is
    /// downloaded, and 2.36 is installed on. A `getconf` first on `PATH`
    /// stands in for the system's.
    // @decisions: D-2767
    #[test]
    #[cfg(target_os = "linux")]
    fn glibc_2_36_is_the_oldest() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = TestDir::new("glibc");
        release(&root.0, "latest/download");
        fs::create_dir_all(root.0.join("home")).unwrap();
        let bin = root.0.join("tools");
        fs::create_dir_all(&bin).unwrap();
        let getconf = bin.join("getconf");
        let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
        let installed = root.0.join("home/.cheby/bin/cheby");
        for (version, refused) in [
            ("2.35", true),
            ("2.28", true),
            ("2.36", false),
            ("3.0", false),
        ] {
            fs::write(&getconf, format!("#!/bin/sh\necho 'glibc {version}'\n")).unwrap();
            fs::set_permissions(&getconf, fs::Permissions::from_mode(0o755)).unwrap();
            let output = install_on(&root.0, &["--no-modify-path"], &path);
            if refused {
                assert_eq!(
                    output.status.code(),
                    Some(1),
                    "{version}: {}",
                    text(&output)
                );
                assert_eq!(
                    text(&output),
                    format!(
                        "error: this system has glibc {version}, and the release needs glibc 2.36 \
                         or newer\n"
                    )
                );
                assert!(!installed.exists(), "{version}");
            } else {
                assert!(output.status.success(), "{version}: {}", text(&output));
                fs::remove_file(&installed).unwrap();
            }
        }
    }

    #[test]
    fn rejects_unknown_options() {
        let root = TestDir::new("options");
        let output = install(&root.0, &["--beta"]);
        assert!(!output.status.success());
        assert!(
            text(&output).contains("unknown option"),
            "{}",
            text(&output)
        );
        let both = install(&root.0, &["--nightly", "--version", "0.1.0"]);
        assert!(!both.status.success());
    }
}
