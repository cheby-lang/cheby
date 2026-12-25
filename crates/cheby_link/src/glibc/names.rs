//! Every function of glibc that a program can bind, with its version on each
//! architecture (D-3185): what the `@external`s of a package may name beyond
//! [`super::STUB_SYMBOLS`], whichever system the build runs on. The list is
//! `names.txt`, which says how it is written.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::{Arch, Library};

/// The list.
const TEXT: &str = include_str!("names.txt");

/// A function of glibc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    /// The library that defines it.
    pub library: Library,
    /// Its version's numbers on x86-64, such as `2.2.5`.
    x86_64: Option<&'static str>,
    /// Its version's numbers on aarch64.
    aarch64: Option<&'static str>,
}

impl Function {
    /// The version that a link for `arch` binds, such as `GLIBC_2.2.5`, or
    /// `None` where the function does not exist.
    #[must_use]
    pub fn version(&self, arch: Arch) -> Option<String> {
        let numbers = match arch {
            Arch::X86_64 => self.x86_64,
            Arch::Aarch64 => self.aarch64,
        };
        numbers.map(|numbers| format!("GLIBC_{numbers}"))
    }
}

/// The list's functions by name.
fn table() -> &'static HashMap<&'static str, Function> {
    static TABLE: OnceLock<HashMap<&str, Function>> = OnceLock::new();
    TABLE.get_or_init(|| functions().collect())
}

/// Every function of the list, in its order.
pub fn functions() -> impl Iterator<Item = (&'static str, Function)> {
    let mut group = None;
    TEXT.lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(move |line| {
            let names = if let Some(head) = line.strip_prefix('[') {
                group = heading(head.trim_end_matches(']'));
                ""
            } else {
                line
            };
            let group = group;
            names
                .split_whitespace()
                .filter_map(move |name| Some((name, group?)))
        })
}

/// What a group's heading, `<library> <x86-64> <aarch64>`, says of its names.
fn heading(text: &'static str) -> Option<Function> {
    let mut parts = text.split(' ');
    let library = match parts.next()? {
        "c" => Library::C,
        "m" => Library::M,
        _ => return None,
    };
    let mut version = || Some(parts.next()?).map(|v| (v != "-").then_some(v));
    Some(Function {
        library,
        x86_64: version()?,
        aarch64: version()?,
    })
}

/// The function `name` of glibc and its version for `arch`, or `None` when
/// glibc has none there.
#[must_use]
pub fn function(name: &str, arch: Arch) -> Option<(Library, String)> {
    let function = table().get(name)?;
    Some((function.library, function.version(arch)?))
}
