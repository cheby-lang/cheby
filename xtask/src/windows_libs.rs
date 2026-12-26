//! `cargo xtask windows-libs`: makes the pinned list of Microsoft's packages
//! that a link for Windows needs, `crates/cheby_driver/src/windows_libs/pinned.txt`
//! (D-3130, D-3131, D-3135).
//!
//! - The Windows SDK's libraries are in the packages
//!   `Microsoft.Windows.SDK.CPP.x64` and `.arm64` of nuget.org. Its
//!   catalog gives each package's length, its SHA-512 and the path and
//!   length of each file, so these rows need no download.
//! - The static C runtime is in a package of Visual Studio, which the
//!   manifest of the release channel names. Its rows need the package: the
//!   manifest lists no files, and its lengths are not always right. So the command asks whether you accept
//!   Microsoft's licence terms, as `cheby build` does, before it downloads
//!   anything. Then it fetches every package of the new list, as `cheby
//!   build` will, into `target/windows-libs/`.
//! - `--pinned` leaves the whole list as it is, and fetches what it pins
//!   for the Windows that the command runs on (D-3165), or with `--both` for
//!   both Windows platforms, on any host (D-3197). `--dir` names another
//!   directory than `target/windows-libs/` (D-3256).
//! - `--sdk-only` leaves the rows of the C runtime as they are, and
//!   downloads no package.
//!
//! The files stay under `target/`: nothing of Microsoft's is committed or
//! uploaded.

use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use cheby_driver::fetch::{HTTPS, Origin, download, run_tool};
use cheby_driver::windows_libs::{
    self as libs, Arch, Hash, LIBRARIES, LICENSE_VAR, LibFile, List, Package, Request, Terms, zip,
};
use serde_json::Value;

/// Where the list is, from the repository root.
const LIST: &str = "crates/cheby_driver/src/windows_libs/pinned.txt";

/// The release channel of Visual Studio 2022.
const CHANNEL: &str = "https://aka.ms/vs/17/release/channel";

/// What messages name.
const BY: &str = "cargo xtask windows-libs";

const HEADER: &str = "\
# Microsoft's packages that a link for Windows needs, and the files kept of
# each. `cargo xtask windows-libs` writes this file (D-3131, D-3135). It holds
# names, lengths and hashes, and nothing of Microsoft's. Each hash is
# the one that Microsoft publishes for the package. The length is that of the
# package itself.
";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The version of the Windows SDK's packages on nuget.org
    #[arg(long, default_value = "10.0.26100.9457")]
    sdk: String,
    /// The version of the C++ toolset in the names of Visual Studio's packages
    #[arg(long, default_value = "14.44.17.14")]
    toolset: String,
    /// Keep the rows of the C runtime, and download no package
    #[arg(long)]
    sdk_only: bool,
    /// Leave the list as it is, and fetch what it pins for this Windows
    #[arg(long, conflicts_with_all = ["sdk", "toolset", "sdk_only"])]
    pinned: bool,
    /// Fetch for both Windows platforms, on any host, for builds with `--platform`
    #[arg(long, requires = "pinned")]
    both: bool,
    /// Fetch into this directory instead of `target/windows-libs`;
    /// `CHEBY_WINDOWS_LIBS` then names it for the builds
    #[arg(long, requires = "pinned", value_name = "DIR")]
    dir: Option<PathBuf>,
}

/// Runs the command.
pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let path = root.join(LIST);
    let old = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let old = List::parse(&old)?;
    if args.pinned {
        let dir = match &args.dir {
            Some(dir) => std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?,
            None => root.join("target").join("windows-libs"),
        };
        return fetch_pinned(&dir, &old, args.both);
    }
    let mut list = List::default();
    let mut sdk = Vec::new();
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let (package, terms) = sdk_package(arch, &args.sdk)?;
        sdk.push(package);
        if !list.terms.contains(&terms) {
            list.terms.push(terms);
        }
    }
    let channel = json(CHANNEL)?;
    list.terms.push(tools_terms(&channel)?);
    let dir = root.join("target").join("windows-libs");
    let runtime = if args.sdk_only {
        old.packages
            .into_iter()
            .filter(|package| !package.url.contains("nuget.org/"))
            .collect()
    } else {
        ask(&dir, &list.terms)?;
        runtime_packages(&channel, &args.toolset, &dir)?
    };
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let of = |package: &&Package| package.platform == arch.platform();
        list.packages.extend(runtime.iter().filter(of).cloned());
        list.packages.extend(sdk.iter().filter(of).cloned());
    }
    if let Some(package) = list
        .packages
        .iter()
        .find(|package| !libs::HOSTS.iter().any(|host| package.url.starts_with(host)))
    {
        return Err(format!("{} is on no known host of Microsoft", package.url));
    }
    let text = format!("{HEADER}{}", list.to_text());
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("wrote {LIST}");
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let size = |keep: fn(&Package) -> u64| -> u64 { list.of(arch.platform()).map(keep).sum() };
        println!(
            "{}: {} bytes to download, {} to keep",
            arch.platform(),
            size(|package| package.size),
            size(|package| package.files.iter().map(|file| file.size).sum())
        );
        if args.sdk_only {
            continue;
        }
        let found = libs::locate(Request {
            list: &list,
            arch,
            dir: &dir,
            variable: None,
            ask: None,
            options: HTTPS,
        })
        .map_err(|e| e.to_string())?;
        println!("{}: fetched into {}", arch.platform(), found.dir.display());
    }
    Ok(())
}

/// Fetches what `list` pins for the host into `dir`, once the terms are
/// accepted. `cargo xtask test` finds it in `target/windows-libs/` (D-3165).
/// CI caches `target/` and names a directory elsewhere (D-3256).
fn fetch_pinned(dir: &Path, list: &List, both: bool) -> Result<(), String> {
    let arches = if both {
        vec![Arch::X86_64, Arch::Aarch64]
    } else {
        vec![Arch::host().ok_or(
            "a build for this host links without Microsoft's libraries; `--both` fetches them for \
             builds with `--platform`",
        )?]
    };
    for arch in arches {
        fetch_for(dir, list, arch)?;
    }
    Ok(())
}

/// Fetches what `list` pins for `arch` into `dir`.
fn fetch_for(dir: &Path, list: &List, arch: Arch) -> Result<(), String> {
    let mut prompt = libs::ask_on_terminal;
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    let found = libs::locate(Request {
        list,
        arch,
        dir,
        variable: std::env::var_os(LICENSE_VAR),
        ask: if terminal { Some(&mut prompt) } else { None },
        options: HTTPS,
    })
    .map_err(|e| e.to_string())?;
    println!("{}: in {}", arch.platform(), found.dir.display());
    Ok(())
}

/// Asks whether the user accepts `terms`, unless that is recorded in `dir`.
fn ask(dir: &Path, terms: &[Terms]) -> Result<(), String> {
    if libs::accepted(dir, terms) {
        return Ok(());
    }
    let mut prompt = libs::ask_on_terminal;
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    let how = libs::accept(
        terms,
        "a new list of Microsoft's packages",
        260_000_000,
        std::env::var_os(LICENSE_VAR).as_deref(),
        if terminal { Some(&mut prompt) } else { None },
    )
    .map_err(|e| e.to_string())?;
    libs::record(dir, terms, how).map_err(|e| e.to_string())
}

/// The SDK's package for `arch` and its licence terms, from nuget.org's catalog.
fn sdk_package(arch: Arch, version: &str) -> Result<(Package, Terms), String> {
    let short = short_name(arch);
    let id = format!("microsoft.windows.sdk.cpp.{short}");
    let index = json(&format!(
        "https://api.nuget.org/v3/registration5-semver1/{id}/{version}.json"
    ))?;
    let leaf = json(text(&index, "/catalogEntry")?)?;
    if text(&leaf, "/packageHashAlgorithm")? != "SHA512" {
        return Err(format!("the catalog gives no SHA-512 of {id} {version}"));
    }
    let entries: Vec<(String, u64)> = array(&leaf, "/packageEntries")?
        .iter()
        .map(|entry| {
            Ok((
                text(entry, "/fullName")?.to_owned(),
                number(entry, "/length")?,
            ))
        })
        .collect::<Result<_, String>>()?;
    let files = kept(&entries, |name| {
        [
            format!("c/um/{short}/{name}"),
            format!("c/ucrt/{short}/{name}"),
        ]
    });
    let package = Package {
        platform: arch.platform().to_owned(),
        size: number(&leaf, "/packageSize")?,
        hash: Hash::Sha512(hex_of_base64(text(&leaf, "/packageHash")?)?),
        url: format!("https://api.nuget.org/v3-flatcontainer/{id}/{version}/{id}.{version}.nupkg"),
        files,
    };
    let terms = Terms {
        url: text(&leaf, "/licenseUrl")?.to_owned(),
        title: "Microsoft Windows SDK".to_owned(),
    };
    Ok((package, terms))
}

/// The licence terms that `channel` names for Visual Studio's Build Tools,
/// the product whose packages hold the C runtime.
fn tools_terms(channel: &Value) -> Result<Terms, String> {
    let product = array(channel, "/channelItems")?
        .iter()
        .find(|item| item["id"] == "Microsoft.VisualStudio.Product.BuildTools")
        .ok_or("the channel names no Build Tools")?;
    let english = array(product, "/localizedResources")?
        .iter()
        .find(|text| text["language"] == "en-us")
        .ok_or("the Build Tools have no English text")?;
    Ok(Terms {
        url: text(english, "/license")?.to_owned(),
        title: format!("Microsoft {}", text(english, "/title")?),
    })
}

/// The packages of the static C runtime, downloaded into `dir`.
fn runtime_packages(channel: &Value, toolset: &str, dir: &Path) -> Result<Vec<Package>, String> {
    let manifest = array(channel, "/channelItems")?
        .iter()
        .find(|item| item["id"] == "Microsoft.VisualStudio.Manifests.VisualStudio")
        .ok_or("the channel names no manifest")?;
    let manifest = json(text(manifest, "/payloads/0/url")?)?;
    let mut out = Vec::new();
    for arch in [Arch::X86_64, Arch::Aarch64] {
        let (short, name) = match arch {
            Arch::X86_64 => ("x64", "x64"),
            Arch::Aarch64 => ("arm64", "ARM64"),
        };
        let id = format!("Microsoft.VC.{toolset}.CRT.{name}.Desktop.base");
        let package = array(&manifest, "/packages")?
            .iter()
            .find(|package| package["id"] == id.as_str())
            .ok_or_else(|| format!("the manifest has no package `{id}`"))?;
        let url = text(package, "/payloads/0/url")?;
        let archive = dir.join(format!("{id}.vsix"));
        if !archive.is_file() {
            let partial = archive.with_extension("partial");
            download(url, &partial, Origin::Host(HTTPS), BY).map_err(|e| e.to_string())?;
            std::fs::rename(&partial, &archive)
                .map_err(|e| format!("{}: {e}", archive.display()))?;
        }
        let bytes = std::fs::read(&archive).map_err(|e| format!("{}: {e}", archive.display()))?;
        let sha256 = cheby_driver::proofs::sha256_hex(&bytes);
        let published = text(package, "/payloads/0/sha256")?;
        if !published.eq_ignore_ascii_case(&sha256) {
            println!(
                "note: the server sends another {id} than the manifest names: {} bytes, {sha256}, \
                 not {} bytes, {published}",
                bytes.len(),
                number(package, "/payloads/0/size")?
            );
        }
        let entries: Vec<(String, u64)> = zip::entries(&bytes)?
            .into_iter()
            .map(|entry| (entry.path, entry.size))
            .collect();
        out.push(Package {
            platform: arch.platform().to_owned(),
            size: u64::try_from(bytes.len()).map_err(|e| e.to_string())?,
            hash: Hash::Sha256(sha256),
            url: url.to_owned(),
            files: kept(&entries, |name| [format!("/lib/{short}/{name}")]),
        });
    }
    Ok(out)
}

/// The libraries among `entries`, paths with lengths, in the order of
/// [`LIBRARIES`]: those whose path ends as `paths` says of the name, in any
/// case.
fn kept<const N: usize>(
    entries: &[(String, u64)],
    paths: impl Fn(&str) -> [String; N],
) -> Vec<LibFile> {
    let mut out = Vec::new();
    for name in LIBRARIES {
        let ends = paths(name);
        out.extend(
            entries
                .iter()
                .find(|(path, _)| {
                    let path = path.to_ascii_lowercase();
                    ends.iter().any(|end| path.ends_with(end.as_str()))
                })
                .map(|(path, size)| LibFile {
                    size: *size,
                    name: (*name).to_owned(),
                    path: path.clone(),
                }),
        );
    }
    out
}

const fn short_name(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x64",
        Arch::Aarch64 => "arm64",
    }
}

/// The JSON document at `url`.
fn json(url: &str) -> Result<Value, String> {
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--retry", "2", "--proto", "=https"])
        .arg(url);
    let out = run_tool(curl, "curl", &format!("read `{url}`"), BY).map_err(|e| e.to_string())?;
    let bytes = out
        .stdout
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&out.stdout);
    serde_json::from_slice(bytes).map_err(|e| format!("{url}: {e}"))
}

fn text<'a>(value: &'a Value, pointer: &str) -> Result<&'a str, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("the metadata has no text `{pointer}`"))
}

fn number(value: &Value, pointer: &str) -> Result<u64, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("the metadata has no number `{pointer}`"))
}

fn array<'a>(value: &'a Value, pointer: &str) -> Result<&'a Vec<Value>, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("the metadata has no list `{pointer}`"))
}

/// The bytes of `base64` in lowercase hexadecimal.
fn hex_of_base64(base64: &str) -> Result<String, String> {
    use std::fmt::Write as _;
    let mut out = String::new();
    let (mut bits, mut held) = (0_u32, 0_u32);
    for c in base64.bytes().filter(|&c| c != b'=') {
        let digit = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            .iter()
            .position(|&d| d == c)
            .and_then(|at| u32::try_from(at).ok())
            .ok_or_else(|| format!("`{base64}` is not base64"))?;
        bits = (bits << 6 | digit) & 0xffff;
        held = held.wrapping_add(6);
        if held >= 8 {
            held = held.wrapping_sub(8);
            let _ = write!(out, "{:02x}", bits >> held & 0xff);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{HEADER, hex_of_base64, kept};

    /// The comment at the head of the list is the one the command writes.
    #[test]
    fn windows_libs_header_is_current() {
        let rows = cheby_driver::windows_libs::PINNED
            .strip_prefix(HEADER)
            .unwrap();
        assert!(!rows.contains('#'), "{rows}");
    }

    // @decisions: D-3135
    #[test]
    fn windows_libs_are_found_in_any_case_and_kept_in_lower_case() {
        let entries = [
            ("c/um/x64/kernel32.Lib".to_owned(), 3),
            ("c/um/x64/AdvAPI32.Lib".to_owned(), 2),
            ("c/ucrt_enclave/x64/libucrt.lib".to_owned(), 9),
            ("c/ucrt/x64/libucrt.lib".to_owned(), 1),
            ("c/um/x64/Uuid.Lib".to_owned(), 5),
        ];
        let files: Vec<(String, u64)> = kept(&entries, |name| {
            [format!("c/um/x64/{name}"), format!("c/ucrt/x64/{name}")]
        })
        .into_iter()
        .map(|file| (file.name, file.size))
        .collect();
        assert_eq!(
            files,
            [
                ("libucrt.lib".to_owned(), 1),
                ("kernel32.lib".to_owned(), 3),
                ("advapi32.lib".to_owned(), 2),
            ]
        );
    }

    #[test]
    fn windows_libs_base64() {
        assert_eq!(hex_of_base64("AP/+EA==").unwrap(), "00fffe10");
        assert_eq!(hex_of_base64("Zm9vYmFy").unwrap(), "666f6f626172");
        assert!(hex_of_base64("a b").is_err());
    }
}
