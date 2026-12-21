//! `cargo xtask model-guard`: keeps each TLA+ model under `docs/models` tied to
//! the Rust code it describes (D-2668, D-2712 to D-2715).
//!
//! A model's directory that has a `code.toml` is guarded. That file is the
//! checked list: groups of the model's actions, each with the functions of
//! the code it models, and the model's other definitions, the helpers and
//! the properties, which model no code. A function is named by its file and
//! its path in that file, `crates/…/mod.rs: Shared::notify_parked`, and a
//! Rust parser finds it ([`items`], D-2712).
//!
//! The check compares a commit, `--base`, with the working tree:
//!
//! 1. The list must hold: each action it names is a definition of the
//!    model's `.tla` files, each definition is in it once, and each function
//!    resolves in the working tree. One that does not was moved, renamed or
//!    removed, and fails the check.
//! 2. A function changed when its fingerprint, a hash of its tokens without
//!    comments or layout, differs at the base or the base has no such
//!    function (D-2713). An entry the base's list had and this one has not
//!    counts as a change too.
//! 3. Changed functions pass when a `.tla` or `.cfg` file of the model changed
//!    too, or when `reviewed.toml`, which `--review` writes, records the
//!    current model and each changed function as it is now: someone read the
//!    model against the new code and found it still right (D-2714).
//!
//! It compares with the merge base of `--base` and `HEAD`. CI runs it on a
//! push to `main` from the push's previous head, and on a run started by hand
//! from `origin/main`, so from where the branch leaves it (D-2715).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use quote::ToTokens as _;

/// Where the models are, from the repository root.
const MODELS: &str = "docs/models";

/// The checked list of a model's directory.
const LIST: &str = "code.toml";

/// The record of the last review, in a model's directory.
const RECORD: &str = "reviewed.toml";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Compare the working tree with where `HEAD` meets this commit: `main`
    /// for a branch's changes, a push's previous head for the push's
    #[arg(long, value_name = "REV", default_value = "HEAD")]
    base: String,
    /// Record each model and its functions as they are now in its
    /// `reviewed.toml`, after reading the model against the changed code
    #[arg(long, conflicts_with = "items")]
    review: bool,
    /// Print the functions of a Rust file as the list names them, with their
    /// fingerprints, and check nothing
    #[arg(long, value_name = "FILE")]
    items: Option<PathBuf>,
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    if let Some(file) = &args.items {
        print!("{}", items_listing(root, file)?);
        return Ok(());
    }
    let models = guarded(root)?;
    if models.is_empty() {
        return Err(format!("no directory of {MODELS} has a {LIST}"));
    }
    if args.review {
        for dir in &models {
            let count = review(root, dir)?;
            println!("{dir}/{RECORD}: the model and {count} functions recorded");
        }
        return Ok(());
    }
    let base = commit(root, &args.base)?;
    let mut failed = Vec::new();
    for dir in &models {
        match check(root, dir, &base) {
            Ok(summary) => println!("ok    {summary}"),
            Err(text) => {
                println!("FAIL  {text}");
                failed.push(dir.clone());
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("the guard of {} failed", failed.join(", ")))
    }
}

/// The model directories that have a list, such as `docs/models/scheduler`,
/// sorted.
fn guarded(root: &Path) -> Result<Vec<String>, String> {
    let dir = root.join(MODELS);
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        if entry.path().join(LIST).is_file() {
            found.push(format!("{MODELS}/{}", entry.file_name().to_string_lossy()));
        }
    }
    found.sort();
    Ok(found)
}

/// The commit the guard compares with: the merge base of `rev` and `HEAD`,
/// which is `rev` itself when `HEAD` descends from it (D-2715).
fn commit(root: &Path, rev: &str) -> Result<String, String> {
    let spec = format!("{rev}^{{commit}}");
    let full = git(root, &["rev-parse", "--verify", "--quiet", &spec])?
        .ok_or_else(|| format!("{rev} is not a commit of this repository"))?;
    let base = git(root, &["merge-base", full.trim(), "HEAD"])?
        .ok_or_else(|| format!("{rev} and HEAD have no common commit"))?;
    Ok(base.trim().to_owned())
}

/// Runs git in `root`: its output, or `None` when it exits with status 1 or
/// 128, which is how `rev-parse --verify` and `cat-file -e` say no.
fn git(root: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        return Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()));
    }
    match out.status.code() {
        Some(1 | 128) => Ok(None),
        _ => Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// The files of the repository as they are in the working tree or in a
/// commit.
#[derive(Clone, Copy, Debug)]
enum Tree<'a> {
    Work(&'a Path),
    Commit(&'a Path, &'a str),
}

impl Tree<'_> {
    /// The text of `path`, from the repository root with `/`, or `None`
    /// when the tree has no such file.
    fn read(self, path: &str) -> Result<Option<String>, String> {
        match self {
            Self::Work(root) => {
                let file = root.join(path);
                if !file.is_file() {
                    return Ok(None);
                }
                std::fs::read_to_string(&file)
                    .map(Some)
                    .map_err(|e| format!("{}: {e}", file.display()))
            }
            Self::Commit(root, commit) => {
                let object = format!("{commit}:{path}");
                if git(root, &["cat-file", "-e", &object])?.is_none() {
                    return Ok(None);
                }
                git(root, &["show", &object])
            }
        }
    }
}

/// The functions of one tree's files, each file parsed once.
struct Sources<'a> {
    tree: Tree<'a>,
    /// Each file's functions, by their path in the file, each with the
    /// canonical text of its tokens; `None` for a file the tree lacks or
    /// that does not parse.
    files: BTreeMap<String, Option<BTreeMap<String, String>>>,
}

impl<'a> Sources<'a> {
    const fn new(tree: Tree<'a>) -> Self {
        Self {
            tree,
            files: BTreeMap::new(),
        }
    }

    /// The fingerprint of `function` in this tree, or `None` when it does
    /// not resolve.
    fn fingerprint(&mut self, function: &Function) -> Result<Option<String>, String> {
        if !self.files.contains_key(&function.file) {
            let items = self
                .tree
                .read(&function.file)?
                .and_then(|text| items(&text).ok());
            self.files.insert(function.file.clone(), items);
        }
        Ok(self
            .files
            .get(&function.file)
            .and_then(Option::as_ref)
            .and_then(|items| items.get(&function.item))
            .map(|text| fingerprint(text)))
    }
}

/// A function the list names, as `<file>: <path in the file>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Function {
    file: String,
    item: String,
}

impl Function {
    fn parse(text: &str) -> Result<Self, String> {
        let (file, item) = text
            .split_once(": ")
            .ok_or_else(|| format!("{text:?} is not \"<file>: <function>\""))?;
        let file_like = !file.is_empty() && !file.contains(char::is_whitespace);
        let item_like = !item.is_empty() && item.trim() == item;
        let rust = Path::new(file)
            .extension()
            .is_some_and(|extension| extension == "rs");
        if !file_like || !rust || !item_like {
            return Err(format!("{text:?} is not \"<file>.rs: <function>\""));
        }
        Ok(Self {
            file: file.to_owned(),
            item: item.to_owned(),
        })
    }

    fn name(&self) -> String {
        format!("{}: {}", self.file, self.item)
    }
}

/// `code.toml` as written.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ListFile {
    group: Vec<GroupFile>,
    rest: Rest,
}

/// Actions and the code they model.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupFile {
    actions: Vec<String>,
    code: Vec<String>,
    /// What the actions model, required when the group names no code.
    note: Option<String>,
}

/// The definitions of the model that are not actions.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Rest {
    definitions: Vec<String>,
}

/// Only the functions of a `code.toml`, read leniently, for the base's
/// list.
#[derive(Debug, serde::Deserialize)]
struct OldList {
    #[serde(default)]
    group: Vec<OldGroup>,
}

#[derive(Debug, serde::Deserialize)]
struct OldGroup {
    #[serde(default)]
    code: Vec<String>,
}

/// `reviewed.toml`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    /// The fingerprint of the model's `.tla` and `.cfg` files.
    model: String,
    /// Each function's fingerprint, by its name in the list.
    code: BTreeMap<String, String>,
}

/// A model's list, checked against the model's definitions.
#[derive(Debug)]
struct List {
    /// Each function, with the groups of actions that model it.
    functions: BTreeMap<Function, BTreeSet<String>>,
    /// How many actions the groups name.
    actions: usize,
}

/// Reads the list of the model in `dir` from the working tree and checks it
/// against the model's definitions.
fn list(root: &Path, dir: &str) -> Result<List, String> {
    let path = format!("{dir}/{LIST}");
    let text = Tree::Work(root)
        .read(&path)?
        .ok_or_else(|| format!("{path} does not exist"))?;
    let file: ListFile = toml::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    let defined = definitions(root, dir)?;
    let mut errors = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut functions: BTreeMap<Function, BTreeSet<String>> = BTreeMap::new();
    let mut actions = 0_usize;
    for group in &file.group {
        let names = group.actions.join(", ");
        if group.actions.is_empty() {
            errors.push("a group names no action".to_owned());
        }
        if group.code.is_empty() && group.note.is_none() {
            errors.push(format!(
                "the group of {names} names no code and has no note that says why"
            ));
        }
        for action in &group.actions {
            actions = actions.saturating_add(1);
            if !seen.insert(action) {
                errors.push(format!("{action} is named twice"));
            }
            if !defined.contains(action) {
                errors.push(format!("{action} is not a definition of the model"));
            }
        }
        for text in &group.code {
            match Function::parse(text) {
                Ok(function) => {
                    if !functions.entry(function).or_default().insert(names.clone()) {
                        errors.push(format!("{text} is named twice in the group of {names}"));
                    }
                }
                Err(e) => errors.push(e),
            }
        }
    }
    for name in &file.rest.definitions {
        if !seen.insert(name) {
            errors.push(format!("{name} is named twice"));
        }
        if !defined.contains(name) {
            errors.push(format!("{name}, in rest, is not a definition of the model"));
        }
    }
    for name in &defined {
        if !seen.contains(name.as_str()) {
            errors.push(format!(
                "{name} is a definition of the model that is neither in a group nor in rest"
            ));
        }
    }
    if errors.is_empty() {
        Ok(List { functions, actions })
    } else {
        Err(format!("{path}:\n  {}", errors.join("\n  ")))
    }
}

/// The names the model's `.tla` files define at the start of a line, as
/// `Name ==` or `Name(a, b) ==`, leaving out the module of scenarios, whose
/// name ends in `MC`.
fn definitions(root: &Path, dir: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    for (name, text) in model_files(root, dir)? {
        let is_spec = name
            .strip_suffix(".tla")
            .is_some_and(|stem| !stem.ends_with("MC"));
        if !is_spec {
            continue;
        }
        for line in text.lines() {
            if let Some(defined) = defined_name(line) {
                names.insert(defined.to_owned());
            }
        }
    }
    Ok(names)
}

/// The name a line of TLA+ defines, such as `Notify` in `Notify(I, K) ==`.
fn defined_name(line: &str) -> Option<&str> {
    if !line.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(line.len());
    let (name, rest) = line.split_at(end);
    let rest = match rest.strip_prefix('(') {
        Some(arguments) => arguments.split_once(')')?.1,
        None => rest,
    };
    rest.trim_start().starts_with("==").then_some(name)
}

/// The model's `.tla` and `.cfg` files in the working tree, by name,
/// sorted, with Windows line ends made Unix ones.
fn model_files(root: &Path, dir: &str) -> Result<Vec<(String, String)>, String> {
    let path = root.join(dir);
    let entries = std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_model_file(&name) {
            let text = std::fs::read_to_string(entry.path())
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
            files.push((name, text.replace("\r\n", "\n")));
        }
    }
    files.sort();
    Ok(files)
}

fn is_model_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "tla" || extension == "cfg")
}

/// The fingerprint of the model's `.tla` and `.cfg` files, their names
/// included.
fn model_fingerprint(root: &Path, dir: &str) -> Result<String, String> {
    let mut text = String::new();
    for (name, contents) in model_files(root, dir)? {
        let _ = write!(text, "{name}\0{contents}\0");
    }
    Ok(fingerprint(&text))
}

/// The model's `.tla` and `.cfg` files that differ from `base` in the
/// working tree, untracked ones included.
fn model_changes(root: &Path, dir: &str, base: &str) -> Result<Vec<String>, String> {
    let diff = git(
        root,
        &["diff", "--name-only", "--no-renames", base, "--", dir],
    )?
    .ok_or_else(|| format!("git diff {base} failed"))?;
    let untracked = git(
        root,
        &["ls-files", "--others", "--exclude-standard", "--", dir],
    )?
    .unwrap_or_default();
    let changed: BTreeSet<&str> = diff
        .lines()
        .chain(untracked.lines())
        .filter(|path| is_model_file(path))
        .collect();
    Ok(changed.into_iter().map(str::to_owned).collect())
}

/// A function that changed between the base and the working tree, with its
/// fingerprint now, or `None` when the list no longer names it.
#[derive(Debug)]
struct Changed {
    function: Function,
    now: Option<String>,
}

/// Checks the model in `dir` against the commit `base`: a line that says
/// what passed, or the failure.
fn check(root: &Path, dir: &str, base: &str) -> Result<String, String> {
    let list = list(root, dir)?;
    let mut now = Sources::new(Tree::Work(root));
    let mut then = Sources::new(Tree::Commit(root, base));
    let mut current = BTreeMap::new();
    let mut unresolved = Vec::new();
    for function in list.functions.keys() {
        match now.fingerprint(function)? {
            Some(print) => {
                current.insert(function.clone(), print);
            }
            None => unresolved.push(function.name()),
        }
    }
    if !unresolved.is_empty() {
        return Err(format!(
            "{dir}/{LIST} names {} that the working tree does not have: each was moved, \
             renamed or removed. Update the list, and read the model against the code it \
             names now (D-2712).\n  {}",
            plural(unresolved.len(), "function"),
            unresolved.join("\n  ")
        ));
    }
    let mut changed = Vec::new();
    for (function, print) in &current {
        if then.fingerprint(function)?.as_ref() != Some(print) {
            changed.push(Changed {
                function: function.clone(),
                now: Some(print.clone()),
            });
        }
    }
    let old = Tree::Commit(root, base).read(&format!("{dir}/{LIST}"))?;
    if let Some(old) = old.and_then(|text| toml::from_str::<OldList>(&text).ok()) {
        let dropped: BTreeSet<Function> = old
            .group
            .iter()
            .flat_map(|group| &group.code)
            .filter_map(|text| Function::parse(text).ok())
            .filter(|function| !list.functions.contains_key(function))
            .collect();
        changed.extend(dropped.into_iter().map(|function| Changed {
            function,
            now: None,
        }));
    }
    let short = base.get(..12).unwrap_or(base);
    let counted = format!(
        "{dir}: {} of {}",
        plural(list.functions.len(), "function"),
        plural(list.actions, "action")
    );
    if changed.is_empty() {
        return Ok(format!("{counted}, none changed since {short}"));
    }
    let edits = model_changes(root, dir, base)?;
    if !edits.is_empty() {
        let shown: Vec<&str> = edits.iter().take(3).map(String::as_str).collect();
        let more = match edits.len().saturating_sub(shown.len()) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        return Ok(format!(
            "{counted}, {} changed since {short}, and so did the model: {}{more}",
            changed.len(),
            shown.join(", ")
        ));
    }
    let record = read_record(root, dir)?;
    let model_now = model_fingerprint(root, dir)?;
    let valid = record.as_ref().filter(|record| record.model == model_now);
    let unreviewed: Vec<&Changed> = changed
        .iter()
        .filter(|change| {
            valid.is_none_or(|record| {
                record.code.get(&change.function.name()) != change.now.as_ref()
            })
        })
        .collect();
    if unreviewed.is_empty() {
        return Ok(format!(
            "{counted}, {} changed since {short}, each reviewed in {dir}/{RECORD}",
            changed.len()
        ));
    }
    Err(unreviewed_text(
        dir,
        short,
        &list,
        &unreviewed,
        record.is_some() && valid.is_none(),
    ))
}

/// The failure of a change that touched modeled functions and not the
/// model.
fn unreviewed_text(
    dir: &str,
    short: &str,
    list: &List,
    unreviewed: &[&Changed],
    stale: bool,
) -> String {
    let mut text = format!(
        "{dir}: {} changed since {short}, and the model's .tla and .cfg files did not:",
        plural(unreviewed.len(), "modeled function")
    );
    for change in unreviewed {
        let name = change.function.name();
        match list.functions.get(&change.function) {
            Some(groups) if change.now.is_some() => {
                let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
                let _ = write!(text, "\n  {name} (modeled by {})", groups.join("; "));
            }
            Some(_) | None => {
                let _ = write!(text, "\n  {name} (no longer listed)");
            }
        }
    }
    if stale {
        let _ = write!(
            text,
            "\n{dir}/{RECORD} was written for another version of the model, so it reviews \
             nothing."
        );
    }
    let _ = write!(
        text,
        "\nRead those actions against the new code. If the model no longer describes it, \
         change the model in this change. If it still does, record the review with \
         `cargo xtask model-guard --review` and commit {dir}/{RECORD} (D-2714)."
    );
    text
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn read_record(root: &Path, dir: &str) -> Result<Option<Record>, String> {
    let path = format!("{dir}/{RECORD}");
    let Some(text) = Tree::Work(root).read(&path)? else {
        return Ok(None);
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{path}: {e}"))
}

/// Writes the `reviewed.toml` of the model in `dir` from the working tree,
/// and returns how many functions it records.
fn review(root: &Path, dir: &str) -> Result<usize, String> {
    let list = list(root, dir)?;
    let mut now = Sources::new(Tree::Work(root));
    let mut text = format!(
        "# The last review of the model against its code (D-2714), written by\n\
         # `cargo xtask model-guard --review`: the fingerprint of the model's .tla and\n\
         # .cfg files, and of each function that {LIST} names, as they were when\n\
         # someone read the model against that code and found it right.\n\
         model = \"{}\"\n\n[code]\n",
        model_fingerprint(root, dir)?
    );
    let mut unresolved = Vec::new();
    for function in list.functions.keys() {
        match now.fingerprint(function)? {
            Some(print) => {
                let _ = writeln!(text, "\"{}\" = \"{print}\"", function.name());
            }
            None => unresolved.push(function.name()),
        }
    }
    if !unresolved.is_empty() {
        return Err(format!(
            "{dir}/{LIST} names functions that do not resolve:\n  {}",
            unresolved.join("\n  ")
        ));
    }
    let path = root.join(dir).join(RECORD);
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(list.functions.len())
}

/// `--items`: the functions of `file` as the list names them, one per line
/// after its fingerprint.
fn items_listing(root: &Path, file: &Path) -> Result<String, String> {
    let absolute = std::path::absolute(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let text =
        std::fs::read_to_string(&absolute).map_err(|e| format!("{}: {e}", absolute.display()))?;
    let shown = cheby_test_support::display_relative(&absolute, root).replace('\\', "/");
    let mut out = String::new();
    for (item, tokens) in items(&text).map_err(|e| format!("{shown}: {e}"))? {
        let _ = writeln!(out, "{}  {shown}: {item}", fingerprint(&tokens));
    }
    Ok(out)
}

/// The functions of a Rust file, each by its path in the file, with the
/// canonical text of its tokens (D-2712):
///
/// - `name` for a free function, `module::name` inside an inline module;
/// - `Type::name` for a method of an inherent `impl`, by the last segment
///   of the type's path, without its generic arguments;
/// - `<Type as Trait>::name` for a method of a trait's `impl`;
/// - `Trait::name` for a trait's provided method.
///
/// Definitions that share a path, such as two versions of a function under
/// different `#[cfg]`s, are one function whose text is theirs in order.
fn items(text: &str) -> Result<BTreeMap<String, String>, String> {
    let file = syn::parse_file(text).map_err(|e| format!("does not parse: {e}"))?;
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    collect(&file.items, "", &mut found);
    Ok(found)
}

fn collect(items: &[syn::Item], prefix: &str, found: &mut BTreeMap<String, String>) {
    let mut add = |path: String, tokens: TokenStream| {
        let text = found.entry(path).or_default();
        if !text.is_empty() {
            text.push('\n');
        }
        canonical(tokens, text);
    };
    let mut modules = Vec::new();
    for item in items {
        if let syn::Item::Fn(function) = item {
            add(
                format!("{prefix}{}", function.sig.ident),
                function.to_token_stream(),
            );
        } else if let syn::Item::Impl(block) = item {
            let owner = match &block.trait_ {
                Some((_, path, _)) => {
                    format!("<{} as {}>", type_name(&block.self_ty), last_segment(path))
                }
                None => type_name(&block.self_ty),
            };
            for inner in &block.items {
                if let syn::ImplItem::Fn(method) = inner {
                    add(
                        format!("{prefix}{owner}::{}", method.sig.ident),
                        method.to_token_stream(),
                    );
                }
            }
        } else if let syn::Item::Trait(definition) = item {
            for inner in &definition.items {
                if let syn::TraitItem::Fn(method) = inner
                    && method.default.is_some()
                {
                    add(
                        format!("{prefix}{}::{}", definition.ident, method.sig.ident),
                        method.to_token_stream(),
                    );
                }
            }
        } else if let syn::Item::Mod(module) = item
            && let Some((_, inner)) = &module.content
        {
            modules.push((format!("{prefix}{}::", module.ident), inner));
        }
    }
    for (prefix, inner) in modules {
        collect(inner, &prefix, found);
    }
}

/// The type an `impl` is of: the last segment of its path, or its tokens
/// for another kind of type.
fn type_name(ty: &syn::Type) -> String {
    if let syn::Type::Path(path) = ty {
        last_segment(&path.path)
    } else {
        let mut text = String::new();
        canonical(ty.to_token_stream(), &mut text);
        text.trim_end().to_owned()
    }
}

fn last_segment(path: &syn::Path) -> String {
    path.segments
        .last()
        .map_or_else(String::new, |segment| segment.ident.to_string())
}

/// Appends the canonical text of `tokens` to `out`: each token followed by
/// a space, but a joint punctuation by nothing, and no doc comment, which is
/// a `#[doc = …]` or `#![doc = …]` attribute by then. Comments and layout
/// are not tokens, so they never reach it (D-2713).
fn canonical(tokens: TokenStream, out: &mut String) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut index = 0_usize;
    while let Some(tree) = trees.get(index) {
        if let Some(after) = doc_attribute(&trees, index) {
            index = after;
            continue;
        }
        match tree {
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("( ", ") "),
                    Delimiter::Brace => ("{ ", "} "),
                    Delimiter::Bracket => ("[ ", "] "),
                    Delimiter::None => ("", ""),
                };
                out.push_str(open);
                canonical(group.stream(), out);
                out.push_str(close);
            }
            TokenTree::Ident(ident) => {
                let _ = write!(out, "{ident} ");
            }
            TokenTree::Punct(punct) => {
                out.push(punct.as_char());
                match punct.spacing() {
                    Spacing::Alone => out.push(' '),
                    Spacing::Joint => {}
                }
            }
            TokenTree::Literal(literal) => {
                let _ = write!(out, "{literal} ");
            }
        }
        index = index.saturating_add(1);
    }
}

/// When a doc attribute starts at `index`, the index after it.
fn doc_attribute(trees: &[TokenTree], index: usize) -> Option<usize> {
    let is_char = |at: usize, c: char| matches!(trees.get(at), Some(TokenTree::Punct(punct)) if punct.as_char() == c);
    if !is_char(index, '#') {
        return None;
    }
    let mut at = index.saturating_add(1);
    if is_char(at, '!') {
        at = at.saturating_add(1);
    }
    let Some(TokenTree::Group(group)) = trees.get(at) else {
        return None;
    };
    let first = group.stream().into_iter().next();
    let is_doc = group.delimiter() == Delimiter::Bracket
        && matches!(first, Some(TokenTree::Ident(ident)) if ident == "doc");
    is_doc.then(|| at.saturating_add(1))
}

/// FNV-1a over 128 bits, as 32 hexadecimal digits: the same on every
/// platform and toolchain, and not meant to resist a crafted collision
/// (D-2713).
fn fingerprint(text: &str) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for byte in text.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cheby_test_support::cache::FreshDir;

    const DIR: &str = "docs/models/toy";

    const SPEC: &str = "---- MODULE Toy ----\n\
                        VARIABLE x\n\
                        \n\
                        Init == x = 0\n\
                        \n\
                        \\* Counter::step\n\
                        Step == x' = x + 1\n\
                        \n\
                        Next == Step\n\
                        ====\n";

    const SCENARIOS: &str = "---- MODULE ToyMC ----\nEXTENDS Toy\nSmall == x < 3\n====\n";

    const CHECK: &str = "\\* expect: pass\nINIT Init\nNEXT Next\n";

    const TOY_LIST: &str = "[[group]]\n\
                        actions = [\"Step\"]\n\
                        code = [\"src/lib.rs: Counter::step\"]\n\
                        \n\
                        [rest]\n\
                        definitions = [\"Init\", \"Next\"]\n";

    const CODE: &str = "//! A counter.\n\
                        \n\
                        pub struct Counter {\n    x: u32,\n}\n\
                        \n\
                        impl Counter {\n    \
                            /// One step.\n    \
                            pub fn step(&mut self) {\n        \
                                self.x += 1;\n    \
                            }\n\
                        }\n";

    /// A repository with a toy model and the code it names, committed once;
    /// the guard compares with that commit.
    struct Repo {
        dir: FreshDir,
        base: String,
    }

    impl Repo {
        fn new() -> Self {
            Self::with_list(TOY_LIST)
        }

        fn with_list(list: &str) -> Self {
            let dir = FreshDir::create("cheby-model-guard").unwrap();
            let mut repo = Self {
                dir,
                base: String::new(),
            };
            repo.git(&["init", "-q"]);
            repo.write(&format!("{DIR}/Toy.tla"), SPEC);
            repo.write(&format!("{DIR}/ToyMC.tla"), SCENARIOS);
            repo.write(&format!("{DIR}/small.cfg"), CHECK);
            repo.write(&format!("{DIR}/{LIST}"), list);
            repo.write("src/lib.rs", CODE);
            repo.commit("base");
            repo.base = repo.head();
            repo
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(self.root())
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        }

        fn write(&self, path: &str, text: &str) {
            let file = self.root().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.root().join(path)).unwrap()
        }

        fn replace(&self, path: &str, from: &str, to: &str) {
            let text = self.read(path);
            assert!(text.contains(from), "{path} has no {from:?}");
            self.write(path, &text.replacen(from, to, 1));
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--no-verify", "-m", message]);
        }

        fn head(&self) -> String {
            self.git(&["rev-parse", "HEAD"]).trim().to_owned()
        }

        fn check(&self) -> Result<String, String> {
            check(self.root(), DIR, &self.base)
        }
    }

    /// The package's "Done when" (D-2668): a commit that changes a modeled
    /// function and not the model fails the guard, and names the function
    /// and its action.
    #[test]
    fn a_changed_function_without_a_model_change_fails() {
        let repo = Repo::new();
        assert!(repo.check().unwrap().contains("none changed"));
        repo.replace("src/lib.rs", "self.x += 1", "self.x += 2");
        repo.commit("step by two");
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("1 modeled function changed since"),
            "{error}"
        );
        assert!(
            error.contains("src/lib.rs: Counter::step (modeled by Step)"),
            "{error}"
        );
        assert!(
            error.contains("cargo xtask model-guard --review"),
            "{error}"
        );
        // So does the same change left uncommitted, as `affected` runs it.
        let repo = Repo::new();
        repo.replace("src/lib.rs", "self.x += 1", "self.x += 2");
        assert!(repo.check().is_err());
    }

    #[test]
    fn a_change_to_the_model_in_the_same_range_passes() {
        let repo = Repo::new();
        repo.replace("src/lib.rs", "self.x += 1", "self.x += 2");
        repo.commit("step by two");
        repo.replace(&format!("{DIR}/Toy.tla"), "x' = x + 1", "x' = x + 2");
        repo.commit("the model steps by two");
        let summary = repo.check().unwrap();
        assert!(
            summary.contains("1 changed since") && summary.contains("and so did the model"),
            "{summary}"
        );
        assert!(summary.contains("docs/models/toy/Toy.tla"), "{summary}");
        // A new check counts as a change to the model; the README does not.
        let repo = Repo::new();
        repo.replace("src/lib.rs", "self.x += 1", "self.x += 2");
        repo.write(&format!("{DIR}/README.md"), "The toy.\n");
        assert!(repo.check().is_err());
        repo.write(&format!("{DIR}/big.cfg"), CHECK);
        assert!(repo.check().is_ok());
    }

    /// Comments, doc comments and layout are not tokens of the function, so
    /// they change nothing (D-2713).
    #[test]
    fn comments_and_layout_are_no_change() {
        let repo = Repo::new();
        repo.replace(
            "src/lib.rs",
            "/// One step.",
            "/// One step, by one.\n    /// Always.",
        );
        repo.replace(
            "src/lib.rs",
            "self.x += 1;",
            "// The only step.\n        self.x   +=   1 ;",
        );
        repo.replace("src/lib.rs", "x: u32,", "x: u64,");
        let summary = repo.check().unwrap();
        assert!(summary.contains("none changed"), "{summary}");
    }

    /// A review recorded with `--review` lets the change pass, as long as the
    /// model is the one it was recorded for (D-2714).
    #[test]
    fn a_review_lets_a_change_pass_while_the_model_is_the_same() {
        let mut repo = Repo::new();
        repo.replace(
            "src/lib.rs",
            "self.x += 1",
            "self.x = self.x.wrapping_add(1)",
        );
        assert!(repo.check().is_err());
        assert_eq!(review(repo.root(), DIR).unwrap(), 1);
        let summary = repo.check().unwrap();
        assert!(summary.contains("each reviewed in"), "{summary}");
        // A further change is not reviewed.
        repo.replace("src/lib.rs", "wrapping_add(1)", "saturating_add(1)");
        let error = repo.check().unwrap_err();
        assert!(!error.contains("another version of the model"), "{error}");
        // The model moves on in a commit that a later change starts from:
        // the record was written for the model before, so it reviews
        // nothing, even a change to the code it recorded.
        repo.replace("src/lib.rs", "saturating_add(1)", "wrapping_add(1)");
        repo.replace(
            &format!("{DIR}/Toy.tla"),
            "Next == Step",
            "Next == Step \\/ x > 9",
        );
        repo.commit("a reviewed change, and the model moves on");
        repo.replace(
            "src/lib.rs",
            "self.x = self.x.wrapping_add(1)",
            "self.x += 1",
        );
        repo.commit("back");
        repo.base = repo.head();
        repo.replace(
            "src/lib.rs",
            "self.x += 1",
            "self.x = self.x.wrapping_add(1)",
        );
        let error = repo.check().unwrap_err();
        assert!(error.contains("another version of the model"), "{error}");
        review(repo.root(), DIR).unwrap();
        assert!(repo.check().is_ok());
    }

    /// A function that moved to another file, or was renamed, no longer
    /// resolves, and a list that follows it is a change (D-2712).
    #[test]
    fn a_moved_or_renamed_function_is_noticed() {
        let repo = Repo::new();
        repo.replace("src/lib.rs", "pub fn step(", "pub fn advance(");
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("does not have") && error.contains("src/lib.rs: Counter::step"),
            "{error}"
        );
        repo.replace(
            &format!("{DIR}/{LIST}"),
            "Counter::step",
            "Counter::advance",
        );
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("src/lib.rs: Counter::advance (modeled by Step)"),
            "{error}"
        );
        repo.replace(
            &format!("{DIR}/Toy.tla"),
            "\\* Counter::step",
            "\\* Counter::advance",
        );
        assert!(repo.check().is_ok());

        let repo = Repo::new();
        repo.write("src/counter.rs", &repo.read("src/lib.rs"));
        repo.write("src/lib.rs", "//! A counter.\n\nmod counter;\n");
        let error = repo.check().unwrap_err();
        assert!(error.contains("src/lib.rs: Counter::step"), "{error}");
        // The function as it was, in its new file: still a change.
        repo.replace(&format!("{DIR}/{LIST}"), "src/lib.rs", "src/counter.rs");
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("src/counter.rs: Counter::step (modeled by Step)"),
            "{error}"
        );
    }

    #[test]
    fn an_entry_dropped_from_the_list_is_a_change() {
        let list = TOY_LIST.replace(
            "[\"src/lib.rs: Counter::step\"]",
            "[\"src/lib.rs: Counter::step\", \"src/lib.rs: helper\"]",
        );
        let mut repo = Repo::with_list(&list);
        repo.write("src/lib.rs", &format!("{CODE}\nfn helper() {{}}\n"));
        repo.commit("a helper");
        repo.base = repo.head();
        repo.replace(&format!("{DIR}/{LIST}"), ", \"src/lib.rs: helper\"", "");
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("src/lib.rs: helper (no longer listed)"),
            "{error}"
        );
        review(repo.root(), DIR).unwrap();
        assert!(repo.check().is_ok());
    }

    /// Every action the list names is a definition of the model, and every
    /// definition is in the list.
    #[test]
    fn the_list_covers_the_model() {
        let repo = Repo::new();
        repo.replace(
            &format!("{DIR}/{LIST}"),
            "[\"Step\"]",
            "[\"Step\", \"Stop\"]",
        );
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("Stop is not a definition of the model"),
            "{error}"
        );

        let repo = Repo::new();
        repo.replace(
            &format!("{DIR}/Toy.tla"),
            "Next ==",
            "Reset == x' = 0\n\nNext ==",
        );
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("Reset is a definition of the model that is neither"),
            "{error}"
        );

        let repo = Repo::new();
        repo.replace(
            &format!("{DIR}/{LIST}"),
            "code = [\"src/lib.rs: Counter::step\"]",
            "code = []",
        );
        let error = repo.check().unwrap_err();
        assert!(error.contains("names no code and has no note"), "{error}");
        repo.replace(
            &format!("{DIR}/{LIST}"),
            "code = []",
            "code = []\nnote = \"Foreign code.\"",
        );
        // The list holds now, and the entry it dropped is a change.
        let error = repo.check().unwrap_err();
        assert!(
            error.contains("src/lib.rs: Counter::step (no longer listed)"),
            "{error}"
        );
    }

    #[test]
    fn items_are_named_by_their_path_in_the_file() {
        let found = items(
            "fn free() {}\n\
             struct Generic<T>(T);\n\
             impl<T> Generic<T> { fn method(&self) {} }\n\
             impl std::fmt::Debug for Generic<u8> {\n\
                 fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }\n\
             }\n\
             trait Look { fn look(&self) -> u8 { 1 } fn required(&self); }\n\
             mod inner { pub(super) fn nested() {} }\n\
             #[cfg(unix)] fn twice() { one() }\n\
             #[cfg(not(unix))] fn twice() { two() }\n",
        )
        .unwrap();
        let names: Vec<&str> = found.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "<Generic as Debug>::fmt",
                "Generic::method",
                "Look::look",
                "free",
                "inner::nested",
                "twice"
            ]
        );
        let twice = &found["twice"];
        assert!(twice.contains("one") && twice.contains("two"), "{twice}");
        assert_eq!(
            canonical_of("/// Doc.\n#[inline] fn f(a: &u8) -> u8 { *a } // c"),
            "# [ inline ] fn f ( a : & u8 ) -> u8 { * a } "
        );
    }

    fn canonical_of(text: &str) -> String {
        let tokens: TokenStream = text.parse().unwrap();
        let mut out = String::new();
        canonical(tokens, &mut out);
        out
    }

    #[test]
    fn tla_definitions_are_read_from_line_starts() {
        assert_eq!(defined_name("Notify(I, K) =="), Some("Notify"));
        assert_eq!(defined_name("TFire =="), Some("TFire"));
        assert_eq!(defined_name("vars == <<x>>"), Some("vars"));
        assert_eq!(defined_name("    /\\ x' = x"), None);
        assert_eq!(defined_name("VARIABLE x"), None);
        assert_eq!(
            defined_name("Next1(r) == [r EXCEPT !.pc = @ + 1]"),
            Some("Next1")
        );
        assert_eq!(fingerprint("").len(), 32);
        assert_ne!(fingerprint("a"), fingerprint("b"));
    }

    /// The scheduler's list holds against the model and every function it
    /// names resolves, in every platform's test run, not only in CI's
    /// guard.
    #[test]
    fn the_scheduler_list_resolves() {
        let root = cheby_test_support::repo_root();
        let dir = format!("{MODELS}/scheduler");
        let list = list(&root, &dir).unwrap();
        let mut now = Sources::new(Tree::Work(&root));
        let unresolved: Vec<String> = list
            .functions
            .keys()
            .filter(|function| now.fingerprint(function).unwrap().is_none())
            .map(Function::name)
            .collect();
        assert!(unresolved.is_empty(), "{unresolved:#?}");
        assert!(read_record(&root, &dir).unwrap().is_some());
    }
}
