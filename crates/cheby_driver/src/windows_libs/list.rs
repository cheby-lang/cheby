//! The pinned list of Microsoft's packages, `pinned.txt` (D-3131).
//!
//! One record per line, with fields between single spaces, and `#` lines as
//! comments:
//!
//! ```text
//! terms <url> <title>
//! package <platform> <size> <hash> <url>
//! file <size> <name> <path in the package>
//! ```
//!
//! `terms` names licence terms that the packages come under. A `file`
//! belongs to the `package` above it and is kept as `<name>`, in lower
//! case, since `lld-link` looks a name up as it is written and Microsoft
//! spells the same library `kernel32.Lib` and `ntdll.lib`. `<hash>` is
//! `sha256:` or `sha512:` and lowercase hexadecimal digits, whichever
//! Microsoft publishes. `cargo xtask windows-libs` writes the file.

use std::fmt::Write as _;

use super::sha512::sha512_hex;
use crate::proofs::sha256_hex;

/// Everything the packages of all platforms are pinned to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    /// The licence terms of the packages.
    pub terms: Vec<Terms>,
    /// The packages of every platform.
    pub packages: Vec<Package>,
}

/// Licence terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    /// Where they are published.
    pub url: String,
    /// What they are for.
    pub title: String,
}

/// One package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// The platform of §13.1 whose links need it.
    pub platform: String,
    /// Its length in bytes.
    pub size: u64,
    /// Its hash.
    pub hash: Hash,
    /// Where it is published.
    pub url: String,
    /// The files that are kept of it.
    pub files: Vec<LibFile>,
}

/// One library that is kept of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibFile {
    /// Its length in bytes.
    pub size: u64,
    /// The name it is kept under.
    pub name: String,
    /// Its path in the package.
    pub path: String,
}

/// The hash of a package, in lowercase hexadecimal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hash {
    /// SHA-256, which Visual Studio's manifest gives.
    Sha256(String),
    /// SHA-512, which nuget.org gives.
    Sha512(String),
}

impl Hash {
    /// Whether `bytes` have this hash.
    #[must_use]
    pub fn is_of(&self, bytes: &[u8]) -> bool {
        match self {
            Self::Sha256(hex) => sha256_hex(bytes) == *hex,
            Self::Sha512(hex) => sha512_hex(bytes) == *hex,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (kind, hex) = text.split_once(':')?;
        let digits = hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        match kind {
            "sha256" if digits && hex.len() == 64 => Some(Self::Sha256(hex.to_owned())),
            "sha512" if digits && hex.len() == 128 => Some(Self::Sha512(hex.to_owned())),
            _ => None,
        }
    }
}

impl std::fmt::Display for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sha256(hex) => write!(f, "sha256:{hex}"),
            Self::Sha512(hex) => write!(f, "sha512:{hex}"),
        }
    }
}

impl List {
    /// Reads the text of a list.
    ///
    /// # Errors
    ///
    /// The first line that is no record.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut list = Self::default();
        for (n, line) in (1_usize..).zip(text.lines()) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            list.record(line)
                .ok_or_else(|| format!("line {n} is no record: `{line}`"))?;
        }
        Ok(list)
    }

    /// Adds the record on `line`; `None` when it is none.
    fn record(&mut self, line: &str) -> Option<()> {
        let (kind, rest) = line.split_once(' ')?;
        match kind {
            "terms" => {
                let (url, title) = rest.split_once(' ')?;
                self.terms.push(Terms {
                    url: url.to_owned(),
                    title: title.to_owned(),
                });
            }
            "package" => {
                let mut fields = rest.splitn(4, ' ');
                self.packages.push(Package {
                    platform: fields.next()?.to_owned(),
                    size: fields.next()?.parse().ok()?,
                    hash: Hash::parse(fields.next()?)?,
                    url: fields.next()?.to_owned(),
                    files: Vec::new(),
                });
            }
            "file" => {
                let mut fields = rest.splitn(3, ' ');
                let file = LibFile {
                    size: fields.next()?.parse().ok()?,
                    name: fields.next()?.to_owned(),
                    path: fields.next()?.to_owned(),
                };
                // The name becomes a file of the cache.
                let plain = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.');
                if !file.name.bytes().all(plain) || file.name.starts_with('.') {
                    return None;
                }
                self.packages.last_mut()?.files.push(file);
            }
            _ => return None,
        }
        Some(())
    }

    /// The records as the lines that [`List::parse`] reads.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for Terms { url, title } in &self.terms {
            let _ = writeln!(out, "terms {url} {title}");
        }
        for package in &self.packages {
            package.write(&mut out);
        }
        out
    }

    /// The packages of `platform`.
    pub fn of<'a>(&'a self, platform: &'a str) -> impl Iterator<Item = &'a Package> + 'a {
        self.packages
            .iter()
            .filter(move |package| package.platform == platform)
    }

    /// The first 16 digits of a SHA-256 of what is kept for `platform`: two
    /// lists that keep the same files of the same packages agree on it.
    #[must_use]
    pub fn id(&self, platform: &str) -> String {
        let mut text = String::new();
        for package in self.of(platform) {
            package.write(&mut text);
        }
        let mut hex = sha256_hex(text.as_bytes());
        hex.truncate(16);
        hex
    }
}

impl Package {
    fn write(&self, out: &mut String) {
        let _ = writeln!(
            out,
            "package {} {} {} {}",
            self.platform, self.size, self.hash, self.url
        );
        for LibFile { size, name, path } in &self.files {
            let _ = writeln!(out, "file {size} {name} {path}");
        }
    }
}
