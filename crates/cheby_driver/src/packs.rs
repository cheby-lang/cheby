//! The packs of the platforms that `cheby` does not run on (D-2476): the
//! runtime archive that a build with `--platform` links.
//!
//! - `CHEBY_PACKS` names a directory of archives (D-3184). Nothing is
//!   fetched, and no sum is checked: the user chose the files.
//! - Otherwise a released `cheby` holds each pack's SHA-256 ([`Packs`],
//!   D-3191). The pack is the asset [`Pack::asset`] of the release that this
//!   `cheby` came with, and it is kept in the build cache, in
//!   `v1/packs/<platform>-<sum>/` ([`Pack::dir`]). When it is missing there,
//!   the asset is downloaded with the `curl` on `PATH`, checked against the
//!   sum, unpacked with the `tar` on `PATH`, and renamed into place, as
//!   `cheby verify` gets its solver (D-2707, D-3192).
//! - A `cheby` built from source holds no sum, since no release has a
//!   runtime of its sources, so it fetches nothing.
//!
//! So a build whose pack is in the cache needs no network. The fetch comes
//! after the program has compiled, as that of Microsoft's libraries
//! (D-3163).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use cheby_link::archive::archive_file;

use crate::fetch::{Origin, WorkDir, download, run_tool};
use crate::{Cache, Error, Platform};

/// The command that messages name.
const BY: &str = "cheby build";

/// The pack of a platform, as `cheby` holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pack {
    /// The platform's name, as [`Platform::name`] has it.
    pub platform: &'static str,
    /// The SHA-256 of the asset, in lowercase hex digits.
    pub sum: &'static str,
    /// The length of the runtime archive in it.
    pub len: u64,
}

impl Pack {
    /// The name of its directory: the platform and the first 16 digits of
    /// the sum, so that packs of several releases lie side by side.
    fn dir(&self) -> String {
        format!(
            "{}-{}",
            self.platform,
            self.sum.get(..16).unwrap_or(self.sum)
        )
    }

    /// The name of the asset. The one directory in it is `pack-<platform>`.
    fn asset(&self) -> String {
        format!("pack-{}.tar.gz", self.dir())
    }
}

/// The packs of the release that this `cheby` came with.
#[derive(Clone, Debug)]
pub struct Packs {
    /// The URL of the directory with the release's assets.
    pub release: String,
    /// Whether the release is the nightly one, which drops old packs
    /// (D-3192).
    pub nightly: bool,
    /// The packs, one per platform.
    pub packs: &'static [Pack],
}

static HELD: OnceLock<Packs> = OnceLock::new();

/// Registers the packs of the running `cheby` (D-3191). A second call
/// changes nothing.
pub fn hold(packs: Packs) {
    let _ = HELD.set(packs);
}

/// The runtime archive of a build for another platform.
#[derive(Debug)]
pub(crate) enum Archive {
    /// The file is there.
    Here(PathBuf),
    /// The pack comes from the release.
    ToFetch(ToFetch),
}

/// A pack that is not in the cache.
#[derive(Debug)]
pub(crate) struct ToFetch {
    held: &'static Packs,
    pack: Pack,
    platform: Platform,
}

impl ToFetch {
    /// Fetches the pack into the cache, and returns its runtime archive.
    ///
    /// # Errors
    ///
    /// As [`fetch`].
    pub(crate) fn fetch(&self, cache: &Cache) -> Result<PathBuf, Error> {
        fetch(self.held, &self.pack, self.platform, &cache.packs_dir())
    }
}

/// Where the runtime archive of `platform` is, which is not the host's.
/// Nothing is fetched.
///
/// # Errors
///
/// A `CHEBY_PACKS` that is relative or lacks the file, and without it a
/// `cheby` that holds no pack of the platform.
pub(crate) fn find(platform: Platform, cache: &Cache) -> Result<Archive, Error> {
    let named = std::env::var_os(cheby_link::archive::PACKS_VAR).filter(|dir| !dir.is_empty());
    if named.is_none()
        && let Some(held) = HELD.get()
        && let Some(pack) = held.packs.iter().find(|p| p.platform == platform.name())
    {
        let path = path_in(&cache.packs_dir(), pack, platform);
        return Ok(if complete(&path, pack) {
            Archive::Here(path)
        } else {
            Archive::ToFetch(ToFetch {
                held,
                pack: *pack,
                platform,
            })
        });
    }
    cheby_link::archive::pack_archive(named.as_deref(), platform.name(), platform.is_windows())
        .map(Archive::Here)
        .map_err(|e| Error::new(e.to_string()))
}

/// Where the archive of `pack` is in `dir`, the cache's `v1/packs/`.
fn path_in(dir: &Path, pack: &Pack, platform: Platform) -> PathBuf {
    dir.join(pack.dir())
        .join(archive_file(platform.is_windows()))
}

/// Whether the archive `path` is there with its length. Its bytes were
/// checked when they were fetched (D-2116 does the same).
fn complete(path: &Path, pack: &Pack) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == pack.len)
}

/// Downloads `pack` from the release of `held`, checks it and puts what it
/// holds into its directory in `dir`.
///
/// # Errors
///
/// A missing `curl` or `tar`, a failed download, a sum that differs, and
/// an asset without the archive.
fn fetch(held: &Packs, pack: &Pack, platform: Platform, dir: &Path) -> Result<PathBuf, Error> {
    let what = format!("the runtime for `{platform}`");
    let work = WorkDir::new(dir, &what)?;
    let asset = pack.asset();
    let url = format!("{}/{asset}", held.release.trim_end_matches('/'));
    let file = work.path().join(&asset);
    download(&url, &file, Origin::Anywhere, BY).map_err(|e| {
        if held.nightly {
            Error::new(format!(
                "{e}\nThis is {what} of this nightly `cheby`. A nightly's runtimes are deleted after \
                 30 days, and `cheby self update` gets a newer `cheby`"
            ))
        } else {
            e
        }
    })?;
    let bytes = fs::read(&file)
        .map_err(|e| Error::new(format!("cannot read `{}`: {e}", file.display())))?;
    if crate::proofs::sha256_hex(&bytes) != pack.sum {
        return Err(Error::new(format!(
            "what `{url}` serves does not match the checksum that this `cheby` holds, so it was \
             not opened"
        )));
    }
    // `tar` runs in the work directory with relative names: GNU tar reads
    // `D:\…` as a remote host's file.
    let mut tar = Command::new("tar");
    tar.current_dir(work.path()).arg("-xzf").arg(&asset);
    run_tool(tar, "tar", &format!("unpack `{asset}`"), BY)?;
    let unpacked = work.path().join(format!("pack-{}", pack.platform));
    if !complete(&unpacked.join(archive_file(platform.is_windows())), pack) {
        return Err(Error::new(format!(
            "`{asset}` does not hold {what} as this `cheby` expects it"
        )));
    }
    let to = dir.join(pack.dir());
    let path = path_in(dir, pack, platform);
    // A directory that is not complete is in the way of the rename.
    if to.exists() && !complete(&path, pack) {
        fs::remove_dir_all(&to)
            .map_err(|e| Error::new(format!("cannot remove `{}`: {e}", to.display())))?;
    }
    if let Err(e) = fs::rename(&unpacked, &to) {
        // Another command may have put the same pack there first.
        if !complete(&path, pack) {
            return Err(Error::new(format!(
                "cannot move {what} to `{}`: {e}",
                to.display()
            )));
        }
    }
    Ok(path)
}

#[cfg(test)]
#[path = "packs_tests.rs"]
mod tests;
