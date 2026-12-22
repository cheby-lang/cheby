//! The grant check on manifests read from text, with no repository:
//! E0088 with its chain, its help and its edit, W0017 and W0018 (D-2736 to
//! D-2739).

use std::collections::BTreeMap;

use cheby_diag::{SourceMap, Span, render_all};
use cheby_package::{Capabilities, Capability, Manifest};

use super::{Coverage, check, coverage};
use crate::dependencies::{Dependencies, DependencyPackage};

/// A manifest read from `text` as the file `path`.
fn manifest(sources: &mut SourceMap, path: &str, text: &str) -> Manifest {
    let file = sources.add_file(path, text).unwrap();
    let mut diagnostics = Vec::new();
    let manifest = Manifest::parse(file, text, &mut diagnostics).unwrap();
    assert_eq!(diagnostics, [], "{path}");
    manifest
}

/// A git package of `url` at `version` that declares `capabilities`,
/// brought in by `brought_by` through `chain`.
fn git_package(
    sources: &mut SourceMap,
    url: &str,
    version: &str,
    capabilities: &str,
    chain: &[&str],
    brought_by: Span,
) -> DependencyPackage {
    let git = cheby_package::GitUrl::parse(url).unwrap();
    let shown = format!("{}@{version}", git.canonical());
    let text = format!(
        "name = \"p\"\nversion = \"{version}\"\nkind = \"library\"\ncapabilities = {capabilities}\n"
    );
    let manifest = manifest(sources, &format!("{shown}/cheby.toml"), &text);
    DependencyPackage {
        identity: format!("{}#{}", git.canonical(), manifest.version.major_part()),
        root: std::path::PathBuf::from("/nowhere"),
        url: Some(git.canonical().to_owned()),
        git: Some(git),
        overridden_by: None,
        chain: chain.iter().map(|s| (*s).to_owned()).collect(),
        brought_by,
        shown,
        manifest,
        modules: Vec::new(),
        files: Vec::new(),
        keys: BTreeMap::new(),
    }
}

/// What `check` reports, rendered, with the edits of its helps applied to
/// the root manifest's text, one by one.
fn report(
    sources: &SourceMap,
    root: &Manifest,
    root_text: &str,
    dependencies: &Dependencies,
) -> (String, Vec<String>) {
    let warn = super::warns(root, dependencies, &[]);
    let mut diagnostics = check(root, dependencies, warn);
    sources.sort(&mut diagnostics);
    let edited = diagnostics
        .iter()
        .flat_map(|d| &d.helps)
        .flat_map(|h| &h.edits)
        .map(|edit| {
            let start = usize::try_from(edit.span.range.start()).unwrap();
            let end = usize::try_from(edit.span.range.end()).unwrap();
            format!(
                "{}{}{}",
                root_text.get(..start).unwrap(),
                edit.replacement,
                root_text.get(end..).unwrap()
            )
        })
        .collect();
    assert!(
        diagnostics.iter().flat_map(|d| &d.helps).all(|h| !h.fix),
        "a grant is never a sure fix (D-2736)"
    );
    (render_all(&diagnostics, sources), edited)
}

const ROOT: &str = "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nclient = { git = \"https://packages.example/client\", tag = \"v0.3.0\" }\nlocal = { path = \"../local\" }\n";

/// A missing grant is reported at the root's key that brings the package
/// in, with the chain, and its edit adds the table; a path dependency and
/// a package with an empty set need none (D-2509, D-2738).
// @decisions: D-2738
#[test]
fn a_missing_grant_names_the_chain() {
    let mut sources = SourceMap::new();
    let root = manifest(&mut sources, "cheby.toml", ROOT);
    let key = root.dependencies[0].span;
    let client = git_package(
        &mut sources,
        "https://packages.example/client",
        "0.3.0",
        "[]",
        &[],
        key,
    );
    let net = git_package(
        &mut sources,
        "https://packages.example/net/",
        "1.1.0",
        "[\"env\", \"net-connect\"]",
        &["packages.example/client@0.3.0"],
        key,
    );
    let mut local = git_package(
        &mut sources,
        "https://packages.example/local",
        "0.1.0",
        "[\"process\"]",
        &[],
        root.dependencies[1].span,
    );
    local.url = None;
    local.git = None;
    let dependencies = Dependencies {
        packages: vec![net, client, local],
        complete: true,
        ..Dependencies::default()
    };
    let (rendered, edited) = report(&sources, &root, ROOT, &dependencies);
    assert_eq!(
        rendered,
        "error[E0088]: `packages.example/net@1.1.0` declares the capabilities `net-connect` and `env`, which the root package does not grant
 --> cheby.toml:5:1
  |
5 | client = { git = \"https://packages.example/client\", tag = \"v0.3.0\" }
  | ^^^^^^ brings in `packages.example/net@1.1.0`
  |
  = note: the chain that brings it into the build: app -> packages.example/client@0.3.0 -> packages.example/net@1.1.0
  = help: grant it in a new table `[grants]` of `cheby.toml`: `\"https://packages.example/net/\" = [\"net-connect\", \"env\"]`

"
    );
    assert_eq!(
        edited,
        [format!(
            "{ROOT}\n[grants]\n\"https://packages.example/net/\" = [\"net-connect\", \"env\"]\n"
        )]
    );
}

/// A narrow grant is reported at the grant, and its help widens it to what
/// every major of the URL declares; an override adds its note (D-2499,
/// D-2738). A wide name in another grant is W0017, and a grant for a URL
/// with no package W0018, while every dependency loaded (D-2739).
#[test]
fn a_narrow_grant_widens_and_wide_grants_warn() {
    let text = format!(
        "{ROOT}\n[grants]\n\"git@packages.example:net.git\" = [\"net-connect\"]\n\"https://packages.example/client\" = [\"file-read\"]\n\"https://packages.example/old\" = []\n"
    );
    let mut sources = SourceMap::new();
    let root = manifest(&mut sources, "cheby.toml", &text);
    let key = root.dependencies[0].span;
    let client = git_package(
        &mut sources,
        "https://packages.example/client",
        "0.3.0",
        "[]",
        &[],
        key,
    );
    let mut one = git_package(
        &mut sources,
        "https://packages.example/net",
        "1.1.0",
        "[\"net-connect\", \"env\"]",
        &["packages.example/client@0.3.0"],
        key,
    );
    one.overridden_by = Some("../net".to_owned());
    let two = git_package(
        &mut sources,
        "https://packages.example/net",
        "2.0.0",
        "[\"process\"]",
        &[],
        key,
    );
    let mut dependencies = Dependencies {
        packages: vec![one, two, client],
        complete: true,
        ..Dependencies::default()
    };
    let (rendered, edited) = report(&sources, &root, &text, &dependencies);
    let widened = "\"git@packages.example:net.git\" = [\"net-connect\", \"process\", \"env\"]";
    assert_eq!(
        rendered,
        format!("error[E0088]: `packages.example/net@1.1.0` declares the capability `env`, which the root package does not grant
 --> cheby.toml:9:1
  |
9 | \"git@packages.example:net.git\" = [\"net-connect\"]
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ leaves out `env`
  |
  = note: the chain that brings it into the build: app -> packages.example/client@0.3.0 -> packages.example/net@1.1.0
  = note: the directory `../net` of `[overrides]` stands in for it and takes its grant
  = help: widen the grant in `[grants]`: `{widened}`

error[E0088]: `packages.example/net@2.0.0` declares the capability `process`, which the root package does not grant
 --> cheby.toml:9:1
  |
9 | \"git@packages.example:net.git\" = [\"net-connect\"]
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ leaves out `process`
  |
  = note: the chain that brings it into the build: app -> packages.example/net@2.0.0
  = help: widen the grant in `[grants]`: `{widened}`

warning[W0017]: grant of `file-read` to `packages.example/client`, wider than the package's capabilities
  --> cheby.toml:10:38
   |
10 | \"https://packages.example/client\" = [\"file-read\"]
   |                                      ^^^^^^^^^^^ `packages.example/client@0.3.0` does not declare it
   |
   = help: remove it from the grant

warning[W0018]: grant for `packages.example/old`, which no package of the build comes from
  --> cheby.toml:11:1
   |
11 | \"https://packages.example/old\" = []
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ not in the build
   |
   = help: remove the grant

")
    );
    let expected = text.replace(
        "[\"net-connect\"]",
        "[\"net-connect\", \"process\", \"env\"]",
    );
    assert_eq!(edited, [expected.clone(), expected]);
    // A dependency that did not load may be what a grant is for.
    dependencies.complete = false;
    let (rendered, _) = report(&sources, &root, &text, &dependencies);
    assert!(!rendered.contains("warning"), "{rendered}");
    assert_eq!(rendered.matches("error[E0088]").count(), 2);
}

/// A missing grant in a manifest that has `[grants]` is added after its
/// last entry (D-2736).
#[test]
fn a_missing_grant_joins_the_table() {
    let text = format!("{ROOT}\n[grants]\n\"https://packages.example/client\" = []\n\n[runtime]\n");
    let mut sources = SourceMap::new();
    let root = manifest(&mut sources, "cheby.toml", &text);
    let key = root.dependencies[0].span;
    let net = git_package(
        &mut sources,
        "https://packages.example/net",
        "1.0.0",
        "[\"env\"]",
        &["packages.example/client@0.3.0"],
        key,
    );
    let client = git_package(
        &mut sources,
        "https://packages.example/client",
        "0.3.0",
        "[]",
        &[],
        key,
    );
    let dependencies = Dependencies {
        packages: vec![net, client],
        complete: true,
        ..Dependencies::default()
    };
    let (rendered, edited) = report(&sources, &root, &text, &dependencies);
    assert!(
        rendered.contains(
            "= help: grant it in `[grants]`: `\"https://packages.example/net\" = [\"env\"]`"
        ),
        "{rendered}"
    );
    assert_eq!(
        edited,
        [text.replace(
            "\"https://packages.example/client\" = []\n",
            "\"https://packages.example/client\" = []\n\"https://packages.example/net\" = [\"env\"]\n"
        )]
    );
}

/// How a grant meets a set, for the check and for a listing (D-2511).
#[test]
fn coverage_of_a_set() {
    let env = Capabilities::only(Capability::Env);
    let both = env.with(Capability::Process);
    assert_eq!(coverage(Capabilities::NONE, None), Coverage::Covers);
    assert_eq!(coverage(env, None), Coverage::Missing);
    assert_eq!(coverage(env, Some(env)), Coverage::Covers);
    assert_eq!(
        coverage(both, Some(env)),
        Coverage::Narrow(Capabilities::only(Capability::Process))
    );
    assert_eq!(
        coverage(env, Some(both)),
        Coverage::Wider(Capabilities::only(Capability::Process))
    );
    assert_eq!(
        coverage(env, Some(Capabilities::only(Capability::Process))),
        Coverage::Narrow(env)
    );
    assert_eq!(
        coverage(Capabilities::NONE, Some(Capabilities::NONE)),
        Coverage::Covers
    );
}
