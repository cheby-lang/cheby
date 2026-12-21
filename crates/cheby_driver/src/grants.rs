//! Grants over a build (§13.4, D-2499, D-2509, D-2512, D-2514): the root
//! manifest's `[grants]` against the capabilities that each git package of
//! the build declares.
//!
//! Only the root's table applies, and a dependency's is read for its form
//! alone (D-2499). Every git package, a directory that overrides one
//! included, needs a grant of its URL that covers its declared set, and a
//! path dependency needs none (D-2509). A missing or narrow grant is E0088
//! at the root manifest, with the chain of dependencies that brings the
//! package in and the line that grants it (D-2514, D-2738). A grant of a
//! name that no package of its URL declares is W0017, and a grant of a URL
//! that no package of the build has is W0018 (D-2512, D-2739).
//!
//! The check reads manifests only, so it costs nothing and runs in every
//! command that loads a package's dependencies, after the front end, whose
//! errors it neither stops nor hides (D-2736). [`coverage`] is what a
//! listing of the build reads (D-2511), and `warns` says when the
//! warnings are given. [`list`] is that listing, `cheby capabilities`
//! (D-2804).

use std::collections::BTreeMap;
use std::path::Path;

use cheby_diag::{Diagnostic, codes};
use cheby_package::{Capabilities, Capability, Grant, Manifest};

use crate::dependencies::{self, Dependencies, DependencyPackage};
use crate::{CheckOutput, Error};

pub use cheby_package::Capabilities as Set;

/// One package of a build, as `cheby capabilities` lists it (D-2511,
/// D-2804).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// Its name or canonical URL with its version, as locations show it.
    pub shown: String,
    /// The capabilities its manifest declares.
    pub capabilities: Capabilities,
    pub source: ListedSource,
}

/// Where a listed package comes from, and for a git package, its grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListedSource {
    /// The package the command runs in.
    Root,
    /// A path dependency, which needs no grant (D-2509).
    Path,
    /// A git package, or the directory of `[overrides]` that stands in for
    /// one (D-2499).
    Git {
        /// The canonical URL.
        url: String,
        /// The path in `[overrides]` of the directory that stands in for it.
        overridden_by: Option<String>,
        /// What the root grants the URL, `None` without a grant.
        grant: Option<Capabilities>,
        coverage: Coverage,
    },
}

/// The packages of the build of the package at `root`, read from their
/// manifests alone: the root, then its path dependencies, then its git
/// packages, each group sorted by how it is shown (D-2511, D-2804). The
/// manifests' diagnostics come back too, and the list is empty when one is
/// an error: a package that is not downloaded is one, since the listing
/// reaches no network.
///
/// # Errors
///
/// When a file cannot be read, or the store cannot be opened.
pub fn list(root: &Path) -> Result<(CheckOutput, Vec<Listed>), Error> {
    let mut out = CheckOutput::default();
    let Some(manifest) = Manifest::load(root, &mut out.sources, &mut out.diagnostics)? else {
        return Ok((out, Vec::new()));
    };
    // No module is parsed: the listing reads manifests only.
    let dependencies = dependencies::load(
        root,
        &manifest,
        manifest.targets,
        &mut out.sources,
        &mut out.diagnostics,
        &|_, _| true,
    )?;
    out.sources.sort(&mut out.diagnostics);
    if out.diagnostics.iter().any(Diagnostic::is_error) {
        return Ok((out, Vec::new()));
    }
    let mut listed = vec![Listed {
        shown: format!("{}@{}", manifest.name, manifest.version),
        capabilities: manifest.capabilities,
        source: ListedSource::Root,
    }];
    let mut paths = Vec::new();
    let mut gits = Vec::new();
    for package in &dependencies.packages {
        let capabilities = package.manifest.capabilities;
        let Some(url) = &package.url else {
            paths.push(Listed {
                shown: package.shown.clone(),
                capabilities,
                source: ListedSource::Path,
            });
            continue;
        };
        let grant = manifest
            .grants
            .iter()
            .find(|g| g.git.canonical() == url)
            .map(|g| g.capabilities);
        gits.push(Listed {
            shown: package.shown.clone(),
            capabilities,
            source: ListedSource::Git {
                url: url.clone(),
                overridden_by: package.overridden_by.clone(),
                grant,
                coverage: coverage(capabilities, grant),
            },
        });
    }
    paths.sort_by(|a, b| a.shown.cmp(&b.shown));
    gits.sort_by(|a, b| a.shown.cmp(&b.shown));
    listed.extend(paths);
    listed.extend(gits);
    Ok((out, listed))
}

/// How the root's grant of a URL meets the set of a package from it
/// (D-2499, D-2511).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// The grant is the set, or the set is empty and there is no grant.
    Covers,
    /// The set is not empty and the URL has no grant.
    Missing,
    /// The grant leaves out these capabilities of the set.
    Narrow(Capabilities),
    /// The grant covers the set and has these capabilities too.
    Wider(Capabilities),
}

/// How `grant`, the capabilities that the root grants a URL, or `None`
/// without a grant, meets `set`, the set of a package from that URL. A
/// grant that leaves something out is narrow, whatever else it has.
#[must_use]
pub fn coverage(set: Capabilities, grant: Option<Capabilities>) -> Coverage {
    match grant {
        None if set.is_empty() => Coverage::Covers,
        None => Coverage::Missing,
        Some(grant) if !set.is_subset(grant) => Coverage::Narrow(set.difference(grant)),
        Some(grant) if grant == set => Coverage::Covers,
        Some(grant) => Coverage::Wider(grant.difference(set)),
    }
}

/// The grant diagnostics of a build whose root manifest is `root`: E0088
/// for each git package whose set the root's grant does not cover, then,
/// with `warn`, W0017 at each granted name that no package of its URL
/// declares and W0018 at each grant of a URL that no package of the build
/// has. Unsorted.
pub(crate) fn check(root: &Manifest, dependencies: &Dependencies, warn: bool) -> Vec<Diagnostic> {
    let mut by_url: BTreeMap<&str, Vec<&DependencyPackage>> = BTreeMap::new();
    for package in &dependencies.packages {
        if let Some(url) = &package.url {
            by_url.entry(url).or_default().push(package);
        }
    }
    let grant_of = |url: &str| root.grants.iter().find(|g| g.git.canonical() == url);
    let mut out = Vec::new();
    for package in &dependencies.packages {
        // A path dependency needs no grant (D-2509).
        let Some(url) = package.url.as_deref() else {
            continue;
        };
        let grant = grant_of(url);
        let set = package.manifest.capabilities;
        let missing = match coverage(set, grant.map(|g| g.capabilities)) {
            Coverage::Covers | Coverage::Wider(_) => continue,
            Coverage::Missing => set,
            Coverage::Narrow(left_out) => left_out,
        };
        // Every major of the URL, so that the line grants them all (D-2499).
        let needed = by_url.get(url).into_iter().flatten().fold(
            grant.map_or(Capabilities::NONE, |g| g.capabilities),
            |acc, p| acc.union(p.manifest.capabilities),
        );
        out.push(missing_grant(root, package, grant, missing, needed));
    }
    if warn {
        for grant in &root.grants {
            match by_url.get(grant.git.canonical()) {
                None => out.push(unused_grant(grant)),
                Some(packages) => out.extend(wide_grant(grant, packages)),
            }
        }
    }
    out
}

/// Whether the warnings on grants are given in a build whose root manifest
/// is `root`: only when every dependency loaded and the root manifest has
/// no error among `diagnostics`, since a package that failed to load has
/// no set, and a broken grant is its own error (D-2739).
pub(crate) fn warns(
    root: &Manifest,
    dependencies: &Dependencies,
    diagnostics: &[Diagnostic],
) -> bool {
    dependencies.complete
        && !diagnostics
            .iter()
            .any(|d| d.is_error() && d.primary_span().is_some_and(|span| span.file == root.file))
}

/// The names of `set` in code font: ```a```, ```a` and `b```, ```a`, `b` and `c```.
fn names(set: Capabilities) -> String {
    let names: Vec<String> = set.iter().map(|c| format!("`{c}`")).collect();
    match names.as_slice() {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// `the capability `a`` or `the capabilities `a` and `b``.
fn capabilities_phrase(set: Capabilities) -> String {
    let word = if set.iter().nth(1).is_some() {
        "capabilities"
    } else {
        "capability"
    };
    format!("the {word} {}", names(set))
}

/// E0088 for `package`, whose set has `missing` beyond `grant`: at the
/// grant when there is one, and at the root's dependency that brings the
/// package in when there is none. Its help is the grant's whole line,
/// `needed`, with the edit that writes it (D-2514, D-2738).
fn missing_grant(
    root: &Manifest,
    package: &DependencyPackage,
    grant: Option<&Grant>,
    missing: Capabilities,
    needed: Capabilities,
) -> Diagnostic {
    let shown = &package.shown;
    let message = format!(
        "`{shown}` declares {}, which the root package does not grant",
        capabilities_phrase(missing)
    );
    let mut diag = Diagnostic::new(codes::MISSING_GRANT, message);
    let url = match grant {
        Some(grant) => grant.git.source(),
        None => package
            .git
            .as_ref()
            .map_or(shown.as_str(), cheby_package::GitUrl::source),
    };
    let line = format!("\"{url}\" = {needed}");
    diag = match grant {
        Some(grant) => diag.with_primary(grant.span, format!("leaves out {}", names(missing))),
        None if package.chain.is_empty() => diag.with_primary(package.brought_by, "needs a grant"),
        None => diag.with_primary(package.brought_by, format!("brings in `{shown}`")),
    };
    let chain: Vec<&str> = std::iter::once(root.name.as_str())
        .chain(package.chain.iter().map(String::as_str))
        .chain(std::iter::once(shown.as_str()))
        .collect();
    diag = diag.with_note(format!(
        "the chain that brings it into the build: {}",
        chain.join(" -> ")
    ));
    if let Some(path) = &package.overridden_by {
        diag = diag.with_note(format!(
            "the directory `{path}` of `[overrides]` stands in for it and takes its grant"
        ));
    }
    match (grant, root.new_grant) {
        (Some(grant), _) => diag.with_suggestion(
            format!("widen the grant in `[grants]`: `{line}`"),
            grant.value_span,
            needed.to_string(),
        ),
        (None, Some(new)) if new.header => diag.with_suggestion(
            format!("grant it in a new table `[grants]` of `cheby.toml`: `{line}`"),
            new.at,
            new.text(url, needed),
        ),
        (None, Some(new)) => diag.with_suggestion(
            format!("grant it in `[grants]`: `{line}`"),
            new.at,
            new.text(url, needed),
        ),
        (None, None) => diag.with_help(format!("grant it in `[grants]`: `{line}`")),
    }
}

/// W0017 at each name of `grant` that none of `packages`, the packages of
/// its URL, declares (D-2512, D-2739).
fn wide_grant(grant: &Grant, packages: &[&DependencyPackage]) -> Vec<Diagnostic> {
    let declared: Capabilities = packages.iter().fold(Capabilities::NONE, |acc, p| {
        acc.union(p.manifest.capabilities)
    });
    let label = match packages {
        [one] => format!("`{}` does not declare it", one.shown),
        _ => "no package of the URL declares it".to_owned(),
    };
    grant
        .spans
        .iter()
        .filter(|(capability, _)| !declared.contains(*capability))
        .map(|&(capability, span): &(Capability, _)| {
            Diagnostic::new(
                codes::WIDE_GRANT,
                format!(
                    "grant of `{capability}` to `{}`, wider than the package's capabilities",
                    grant.git.canonical()
                ),
            )
            .with_primary(span, label.clone())
            .with_help("remove it from the grant")
        })
        .collect()
}

/// W0018 at `grant`, whose URL no package of the build has (D-2512,
/// D-2739).
fn unused_grant(grant: &Grant) -> Diagnostic {
    Diagnostic::new(
        codes::UNUSED_GRANT,
        format!(
            "grant for `{}`, which no package of the build comes from",
            grant.git.canonical()
        ),
    )
    .with_primary(grant.span, "not in the build")
    .with_help("remove the grant")
}

#[cfg(test)]
#[path = "grants_tests.rs"]
mod tests;
