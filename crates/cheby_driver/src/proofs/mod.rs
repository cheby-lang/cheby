//! `cheby.proofs` (§13.14.6, D-2537): what `cheby verify` writes, and what
//! every build reads to leave out the checks that are proved (D-2536).
//!
//! - [`mod@file`] reads and writes the lines.
//! - [`facts`] gives what a proof reads of each module's items as digests,
//!   and [`Hasher`] hashes a function's part of them into its lines' hashes
//!   (D-2881). The prover and a build call the same code, so a line holds
//!   exactly as long as nothing its proof rests on changed.
//! - [`apply`] reads the proof files of the package and of its dependencies
//!   once the front end is done, and marks the checks of the lines that hold
//!   in the checked bodies ([`cheby_types::thir::Body::proved`]). Lowering
//!   leaves the marked checks out on every target (D-2883).
//! - [`pairs`] says in which modules a proved pair of a type and an interface
//!   lets a function package go without its checks (D-2990).
//! - [`shipped`] has the proofs of std's own pairs, which every build takes
//!   (D-3042).
//! - The marks of a module are part of the keys of its code in the build
//!   cache, so an edit that a line does not survive brings its check back.
//!
//! A build without a proof file of its own hashes nothing here.

pub(crate) mod facts;
mod file;
mod pairs;
pub(crate) mod sha256;
mod shipped;
#[cfg(test)]
mod tests;

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

use cheby_diag::{Diagnostic, SourceMap, Span, TextRange, codes};
use cheby_iface::{DefId, Ice, ModuleId, PackageId};
use cheby_package::{Target, VerifyLevel, VerifyTable};
use cheby_types::checks::{checks, numbered};
use cheby_types::thir::{self, Check, CheckOf};
use rustc_hash::FxHashMap;

pub use self::facts::is_logical;
use self::facts::{ModuleFacts, Naming, OWN, Reference};
pub use self::file::{Lines, PROOFS_FILE, Pair, Pairs, Place, ProofFile, format, parse, read};
use self::sha256::Digest;
pub use self::shipped::std_file;
pub(crate) use self::shipped::std_pairs;
use crate::cache::front::{sealed, unsealed};
use crate::cache::{Hash128, Key, KeyKind};
use crate::frontend::{Checked, Frontend};
use crate::{Cache, Error};

/// The version of the prover's encoding, which every line hashes: raised
/// only when a change to how obligations are stated changes what a proof
/// means, such as the fix of a soundness bug (D-2558). Version 2 is the first
/// that wrote lines, after the fixes of D-2887 to D-2889. Version 3 does
/// not prove a call through an interface that wraps an argument (D-2904).
/// Version 4 reads std through its models (D-2544, D-2545): what they say is
/// not in a line's hash, and the overflow of std's functions became an
/// obligation (D-2945). Version 5 ends five ways to prove what is not so
/// (D-2960 to D-2964), and its lines hash more (D-2965, D-2966). Version 6
/// ends six more (D-3000 to D-3006), assumes what the entries of an
/// interface's functions check, and gives no line to a function whose own
/// contract does not end (D-2995, D-2996).
pub const ENCODING_VERSION: u32 = 6;

/// The lowercase hexadecimal SHA-256 of `bytes`, on every platform, for
/// what `ring` is not built for yet (D-1011, D-2881).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256::hex(&sha256::digest(bytes))
}

/// The proved checks of a build.
#[derive(Debug, Default)]
pub(crate) struct Proofs {
    /// By module, the lines that hold: by item, its words and numbers.
    modules: BTreeMap<ModuleId, ModuleProofs>,
}

#[derive(Debug)]
struct ModuleProofs {
    items: BTreeMap<String, Vec<(String, u32)>>,
    /// The pairs whose packages the module makes without checks.
    pairs: cheby_mir::ProvedPairs,
    /// What the code of the module depends on besides its source: a hash of
    /// `items` and `pairs`.
    digest: Hash128,
}

impl Default for ModuleProofs {
    fn default() -> Self {
        Self {
            items: BTreeMap::new(),
            pairs: cheby_mir::ProvedPairs::default(),
            digest: Hash128([0; 16]),
        }
    }
}

/// A package whose proof file a build reads.
pub(crate) struct Source {
    /// The first segment of its modules' paths in this build, which for a
    /// dependency is its identity (D-1857).
    pub(crate) identity: String,
    /// Its name, the first segment in its proof file.
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    pub(crate) verify: VerifyTable,
}

/// How a build left the lines of a package's own proof file.
struct Read {
    source: Source,
    file: ProofFile,
    text: String,
    stale: Vec<usize>,
}

/// Reads the proof files of `sources`, the root package's first, and marks
/// the checks of the lines that hold for a build for `target` in `front`.
/// Returns W0019 when lines of the root package's file do not hold.
///
/// # Errors
///
/// An [`Ice`] if a module that a warm build left unchecked cannot be read.
pub(crate) fn apply(
    front: &mut Frontend,
    sources: Vec<Source>,
    target: Target,
    map: &mut SourceMap,
) -> Result<Vec<Diagnostic>, Error> {
    let mut files = Vec::new();
    for source in sources {
        // A file that cannot be read proves nothing.
        let Ok(Some(text)) = read(&source.root) else {
            continue;
        };
        files.push(Read {
            file: parse(&text),
            source,
            text,
            stale: Vec::new(),
        });
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut holding: Holding = BTreeMap::new();
    let mut hasher = Hasher::new(front);
    for read in &mut files {
        read.check(&mut hasher, target, &mut holding)?;
    }
    settle(&mut hasher, &mut holding)?;
    let mut held = pairs::Held::new();
    for read in &mut files {
        read.check_pairs(&hasher, target, &holding, &mut held)?;
    }
    drop(hasher);
    let mut proofs = Proofs::default();
    for ((module, item), lines) in holding {
        let found = proofs.modules.entry(module).or_default();
        found.items.insert(item, lines.into_iter().collect());
    }
    for (module, pairs) in pairs::by_module(front, &held) {
        proofs.modules.entry(module).or_default().pairs = pairs;
    }
    for found in proofs.modules.values_mut() {
        let mut key = Key::builder(KeyKind::Proofs, crate::cache::BuildId([0; 16])).str("marks");
        for (item, lines) in &found.items {
            key = key.str(item);
            for (word, number) in lines {
                key = key.str(word).u64(u64::from(*number));
            }
        }
        for (iface, ty) in found.pairs.iter() {
            for def in [ty, iface] {
                key = key.str(&pairs::path_of(front, def).unwrap_or_default());
            }
        }
        found.digest = key.finish().hash();
    }
    // The pairs of std hold in every module of every build, so they are no part
    // of what a module's code depends on (D-3042).
    let shipped = std_pairs(front);
    for found in proofs.modules.values_mut() {
        found.pairs.add(&shipped);
    }
    front.mark(proofs);
    Ok(files
        .into_iter()
        .find(|read| read.source.identity == front.package_name)
        .and_then(|read| read.warning(map))
        .into_iter()
        .collect())
}

impl Read {
    /// Adds the lines that hold to `holding`, and the others to `stale`.
    fn check(
        &mut self,
        hasher: &mut Hasher<'_>,
        target: Target,
        holding: &mut Holding,
    ) -> Result<(), Error> {
        let verify = &self.source.verify;
        let applies = verify.level == VerifyLevel::First || verify.target == Some(target);
        self.stale.clone_from(&self.file.malformed);
        for (place, hash) in &self.file.lines {
            let module = verify
                .modules
                .contains(&place.module)
                .then(|| in_build(&place.module, &self.source))
                .flatten()
                .and_then(|path| hasher.module(&path));
            let proof = match module {
                Some(module) => hasher.proof(module, place, verify.level, verify.target)?,
                None => None,
            };
            match module.zip(proof) {
                Some((module, proof)) if proof.hash == *hash => {
                    if applies {
                        holding
                            .entry((module, place.item.clone()))
                            .or_default()
                            .insert((place.word.clone(), place.number));
                    }
                }
                _ => self.stale.extend(self.file.at.get(place)),
            }
        }
        self.stale.sort_unstable();
        Ok(())
    }

    /// Adds the pairs whose lines hold to `held`, and the other lines to
    /// `stale`. A pair whose proof relies on clauses that a tail call skips
    /// waits for their lines, in `holding` (D-2884).
    fn check_pairs(
        &mut self,
        hasher: &Hasher<'_>,
        target: Target,
        holding: &Holding,
        held: &mut pairs::Held,
    ) -> Result<(), Error> {
        let verify = &self.source.verify;
        let applies = verify.level == VerifyLevel::First || verify.target == Some(target);
        for (pair, hash) in &self.file.pairs {
            let found = match hasher.pair_at(pair, &self.source) {
                Some(of) => hasher
                    .pair_of(of, &self.source, verify.level, verify.target)?
                    .map(|found| (of, found)),
                None => None,
            };
            match found {
                Some((of, (now, closure))) if now == *hash => {
                    if applies && closure.relies.iter().all(|r| relied(holding, r)) {
                        hasher.hold_pair(of, &self.source, held);
                    }
                }
                _ => self.stale.extend(self.file.pairs_at.get(pair)),
            }
        }
        self.stale.sort_unstable();
        Ok(())
    }

    /// W0019 at the first line that does not hold.
    fn warning(self, map: &mut SourceMap) -> Option<Diagnostic> {
        let &first = self.stale.first()?;
        let start: usize = self
            .text
            .split_inclusive('\n')
            .take(first)
            .map(str::len)
            .sum();
        let len = self.text.lines().nth(first).map_or(0, str::len);
        let file = map.add_file(PROOFS_FILE, self.text.as_str()).ok()?;
        let at = |n: usize| u32::try_from(n).unwrap_or(0);
        let count = self.stale.len();
        let (lines, does) = if count == 1 {
            ("line", "does")
        } else {
            ("lines", "do")
        };
        Some(
            Diagnostic::new(
                codes::STALE_PROOFS,
                format!("{count} {lines} of `{PROOFS_FILE}` {does} not hold for this code"),
            )
            .with_primary(
                Span::new(file, TextRange::at(at(start), at(len))),
                if count == 1 {
                    "the check it proved is back in the build"
                } else {
                    "the first of them: the checks they proved are back in the build"
                },
            )
            .with_help("run `cheby verify` to prove the code as it is now"),
        )
    }
}

/// The path in this build of the module that a proof file of `source`
/// names `module`.
fn in_build(module: &str, source: &Source) -> Option<String> {
    let rest = module.strip_prefix(source.name.as_str())?;
    (rest.is_empty() || rest.starts_with("::")).then(|| format!("{}{rest}", source.identity))
}

/// Drops the lines of each function whose proofs may assume the `ensures`
/// clauses of one whose result a tail call can return unchecked (D-2533),
/// or of a call of itself that a build does not check (D-3070), unless those
/// clauses are proved too: the check would be missing in both places
/// (D-2884).
fn settle(hasher: &mut Hasher<'_>, holding: &mut Holding) -> Result<(), Ice> {
    let mut relies: BTreeMap<(ModuleId, String), Rc<Closure>> = BTreeMap::new();
    for (module, item) in holding.keys() {
        if let Some(closure) = hasher.closure(*module, item)? {
            relies.insert((*module, item.clone()), closure);
        }
    }
    loop {
        let missing: Vec<(ModuleId, String)> = relies
            .iter()
            .filter(|(key, _)| holding.contains_key(*key))
            .filter(|(_, closure)| closure.relies.iter().any(|r| !relied(holding, r)))
            .map(|(key, _)| key.clone())
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for key in missing {
            holding.remove(&key);
        }
    }
}

/// Whether `holding` has the `ensures` lines that `relied` asks for.
fn relied(holding: &Holding, (module, item, needs): &Relied) -> bool {
    let proved = holding.get(&(*module, item.clone()));
    let count = proved.map_or(0, |lines| {
        lines.iter().filter(|(word, _)| word == "ensures").count()
    });
    u32::try_from(count).unwrap_or(u32::MAX) >= *needs
}

impl Proofs {
    /// The pairs whose packages `module` makes without checks, those of std
    /// included: `None` when it has no others.
    pub(crate) fn pairs(&self, module: ModuleId) -> Option<&cheby_mir::ProvedPairs> {
        self.modules.get(&module).map(|m| &m.pairs)
    }

    /// What the code of `module` depends on besides its source: `None` when
    /// none of its checks is proved.
    pub(crate) fn digest(&self, module: ModuleId) -> Option<Hash128> {
        self.modules.get(&module).map(|m| m.digest)
    }

    /// Marks the proved checks of `checked`, the module `module`.
    pub(crate) fn mark(&self, front: &Marking<'_>, module: ModuleId, checked: &mut Checked) {
        let Some(proofs) = self.modules.get(&module) else {
            return;
        };
        let interface = std::sync::Arc::clone(&checked.interface);
        let naming = Naming {
            globals: front.globals,
            modules: front.modules,
            set: front.set,
            own: &interface,
        };
        let name = |def: DefId| {
            interface
                .item(def.index)
                .map(|item| front.globals.names.get(item.name))
        };
        let mut marks: FxHashMap<DefId, Vec<Check>> = FxHashMap::default();
        for f in &mut checked.thir.fns {
            let own = f.check_of.is_none();
            if matches!(
                f.check_of,
                Some(CheckOf::Requires(_) | CheckOf::Checked(_) | CheckOf::Interface { .. })
            ) {
                continue;
            }
            let Some(lines) = name(f.def).and_then(|n| proofs.items.get(n)) else {
                continue;
            };
            let Some(body) = f.body.as_mut() else {
                continue;
            };
            let all = checks(body, own, &front.globals.types, &|def| naming.item(def));
            let mut proved: Vec<Check> = lines
                .iter()
                .filter_map(|(word, number)| numbered(&all, word, *number))
                .collect();
            proved.sort_unstable();
            proved.dedup();
            marks.insert(f.def, proved.clone());
            body.proved = proved;
        }
        // The check of a function's `requires` clauses holds a copy of them,
        // with the same expressions, and so does the function that a package
        // holds (D-2952).
        for f in &mut checked.thir.fns {
            if let Some(CheckOf::Requires(of) | CheckOf::Checked(of)) = &f.check_of
                && let Some(proved) = marks.get(of)
                && let Some(body) = f.body.as_mut()
            {
                body.proved.clone_from(proved);
            }
        }
    }
}

/// The front identity of a module whose code leaves out the checks of
/// `digest`, from its own `f2`: a different build of the same source.
pub(crate) fn identity(f2: Hash128, digest: Hash128) -> Hash128 {
    Key::builder(KeyKind::Proofs, crate::cache::BuildId([0; 16]))
        .str("identity")
        .hash(f2)
        .hash(digest)
        .finish()
        .hash()
}

/// The key of the hint that says which checks the last build of the module
/// with the front identity `f2` left out. A warm build decides from it which
/// modules it need not check, before it reads the proof file; a wrong hint
/// costs a check and changes nothing.
pub(crate) fn applied_key(build: crate::cache::BuildId, f2: Hash128) -> Key {
    Key::builder(KeyKind::Proofs, build)
        .str("applied")
        .hash(f2)
        .finish()
}

/// What marking a module reads of the front end.
pub(crate) struct Marking<'a> {
    pub(crate) globals: &'a cheby_iface::Globals,
    pub(crate) modules: &'a cheby_iface::ModuleTable,
    pub(crate) set: &'a cheby_iface::InterfaceSet,
}

/// The hash of a function's lines, and what it rests on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    pub hash: String,
    /// The functions whose bodies the proof may read as definitions
    /// (D-2351), by module and name.
    pub definitions: Vec<(ModuleId, String)>,
}

/// A function by module and name, and how many of its lines another needs.
type Relied = (ModuleId, String, u32);

/// The checks whose lines hold, by the module and the name of their item: the
/// words and the numbers.
type Holding = BTreeMap<(ModuleId, String), BTreeSet<(String, u32)>>;

/// What a line is of.
#[derive(Clone, Copy)]
enum Of<'a> {
    /// A check of a function or of a type.
    Item,
    /// A pair, with the name of its type when the language declares it.
    Pair(&'a str),
}

/// What a function's lines share: the digest of all that its proofs may
/// read.
struct Closure {
    digest: Digest,
    /// The functions whose clauses the proofs may assume and whose results a
    /// tail call can return unchecked, with the `ensures` lines each needs.
    relies: Vec<Relied>,
    definitions: Vec<(ModuleId, String)>,
}

/// Hashes what the proofs of functions rest on (D-2881).
pub struct Hasher<'a> {
    front: &'a Frontend,
    facts: RefCell<FxHashMap<ModuleId, Option<Rc<ModuleFacts>>>>,
    closures: FxHashMap<(ModuleId, String), Option<Rc<Closure>>>,
    handed: OnceCell<BTreeSet<(ModuleId, String)>>,
}

impl std::fmt::Debug for Hasher<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hasher").finish_non_exhaustive()
    }
}

impl<'a> Hasher<'a> {
    pub(crate) fn new(front: &'a Frontend) -> Self {
        Self {
            front,
            facts: RefCell::default(),
            closures: FxHashMap::default(),
            handed: OnceCell::new(),
        }
    }

    /// The module at `path` in this build.
    fn module(&self, path: &str) -> Option<ModuleId> {
        crate::parse_module_path(path).and_then(|path| self.front.modules.find(&path))
    }

    /// The hash of the line at `place` in `module`, under `level` for
    /// `target`: `None` when the module has no such function.
    ///
    /// # Errors
    ///
    /// An internal error if a module's facts cannot be read.
    pub fn proof(
        &mut self,
        module: ModuleId,
        place: &Place,
        level: VerifyLevel,
        target: Option<Target>,
    ) -> Result<Option<Proof>, Error> {
        let Some(closure) = self.closure(module, &place.item)? else {
            return Ok(None);
        };
        Ok(Some(Proof {
            hash: line_hash(
                ENCODING_VERSION,
                level,
                target,
                (&place.word, place.number),
                &closure.digest,
            ),
            definitions: closure.definitions.clone(),
        }))
    }

    /// What the proofs of `item` in `module` rest on: the item with its body,
    /// and all that it and the definitions it calls name.
    fn closure(&mut self, module: ModuleId, item: &str) -> Result<Option<Rc<Closure>>, Ice> {
        let key = (module, item.to_owned());
        if let Some(found) = self.closures.get(&key) {
            return Ok(found.clone());
        }
        let found = self.find_closure(module, item)?.map(Rc::new);
        self.closures.insert(key, found.clone());
        Ok(found)
    }

    fn find_closure(&self, module: ModuleId, item: &str) -> Result<Option<Closure>, Ice> {
        let Some(home) = self.front.modules.get(module).map(|info| info.package) else {
            return Ok(None);
        };
        let space = if item.contains('$') { "c" } else { "v" };
        let root = (module, format!("{space}:{item}"));
        self.close(&BTreeSet::from([root]), home, Of::Item)
    }

    /// What proofs about `roots` rest on: the roots with their bodies, and all
    /// that they and the definitions they call name, for a line of the package
    /// `home`.
    fn close(
        &self,
        roots: &BTreeSet<(ModuleId, String)>,
        home: PackageId,
        of: Of<'_>,
    ) -> Result<Option<Closure>, Ice> {
        // What was read of each item: its signature, and its body too.
        let mut read: BTreeMap<(String, String), (u8, Digest, Option<Digest>)> = BTreeMap::new();
        let mut definitions: BTreeSet<(ModuleId, String)> = BTreeSet::new();
        let mut relies: BTreeSet<Relied> = BTreeSet::new();
        let mut seen: BTreeSet<(ModuleId, String)> = roots.clone();
        let mut work: VecDeque<(ModuleId, String)> = roots.iter().cloned().collect();
        while let Some(at) = work.pop_front() {
            let Some(facts) = self.facts(at.0)? else {
                return Ok(None);
            };
            let Some(item) = facts.items.get(&at.1) else {
                return Ok(None);
            };
            let is_root = roots.contains(&at);
            // The proof of a pair may use what std's file proves of a function
            // of std, which is so for the body that this one has (D-3046).
            let is_pair = matches!(of, Of::Pair(_));
            let reads = is_root || item.defines || is_pair && self.is_std(at.0);
            let body = item.body.as_ref().filter(|_| reads);
            // The proofs of a function assume what its local functions and its
            // calls of itself ensure (D-3070), and those of a pair what the
            // type's functions do.
            let assumed = match of {
                Of::Item => item.own,
                Of::Pair(_) if self.is_std(at.0) => 0,
                Of::Pair(_) => item.own.max(item.needs),
            };
            if is_root && assumed > 0 {
                relies.insert((at.0, name_of(&at.1), assumed));
            }
            if is_root && is_pair && at.1.starts_with("v:") && item.defines {
                definitions.insert((at.0, name_of(&at.1)));
            }
            let mut names: Vec<&Reference> = item.sig.names.iter().collect();
            if let Some(body) = body {
                names.extend(&body.names);
            }
            if is_pair {
                names.extend(&item.sig.given);
                names.extend(body.iter().flat_map(|b| &b.given));
            }
            for name in names {
                let Some(next) = self.resolve(at.0, name) else {
                    return Ok(None);
                };
                if name.1.starts_with("v:") {
                    if self.defines(&next)? {
                        definitions.insert((next.0, name_of(&next.1)));
                    }
                    let needs = self.needs(&next)?;
                    if needs > 0 {
                        relies.insert((next.0, name_of(&next.1), needs));
                    }
                }
                if seen.insert(next.clone()) {
                    work.push_back(next);
                }
            }
            let Some(path) = self.neutral(at.0, home) else {
                return Ok(None);
            };
            // An interface whose package a clause hands on (D-2999).
            let handed = at.1.starts_with("t:") && self.handed()?.contains(&at);
            let flags = u8::from(is_root) | u8::from(body.is_some()) << 1 | u8::from(handed) << 2;
            let body = body.map(|b| b.digest);
            read.insert((path, at.1), (flags, item.sig.digest, body));
        }
        let mut out = Vec::new();
        if let Of::Pair(builtin) = of {
            out.extend_from_slice(builtin.as_bytes());
            out.push(0);
        }
        for ((path, name), (flags, sig, body)) in &read {
            for text in [path, name] {
                let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            out.push(*flags);
            out.extend_from_slice(sig);
            out.extend_from_slice(body.as_ref().map_or(&[], |b| b.as_slice()));
        }
        Ok(Some(Closure {
            digest: sha256::digest(&out),
            relies: relies.into_iter().collect(),
            definitions: definitions.into_iter().collect(),
        }))
    }

    /// Whether a proof reads the body of the function `at`.
    fn defines(&self, at: &(ModuleId, String)) -> Result<bool, Ice> {
        Ok(self
            .facts(at.0)?
            .and_then(|facts| {
                facts
                    .items
                    .get(&at.1)
                    .map(|i| i.defines && i.body.is_some())
            })
            .unwrap_or(false))
    }

    fn is_std(&self, module: ModuleId) -> bool {
        let info = self.front.modules.get(module);
        info.is_some_and(|info| info.package == PackageId::STD)
    }

    /// How many `ensures` lines the function `at` needs before another proof
    /// may rely on its clauses. Std's are trusted, as an `@external`
    /// function's are (D-2349).
    fn needs(&self, at: &(ModuleId, String)) -> Result<u32, Ice> {
        if self.is_std(at.0) {
            return Ok(0);
        }
        Ok(self
            .facts(at.0)?
            .and_then(|facts| facts.items.get(&at.1).map(|i| i.needs))
            .unwrap_or(0))
    }

    /// The item that `name` is in the module `from`.
    fn resolve(&self, from: ModuleId, name: &Reference) -> Option<(ModuleId, String)> {
        let (path, item) = name;
        let module = if let Some(rest) = path.strip_prefix(OWN) {
            let own = self.front.modules.get(from)?.path.to_string();
            let first = own.split("::").next()?;
            self.module(&format!("{first}{rest}"))?
        } else {
            self.module(path)?
        };
        Some((module, item.clone()))
    }

    /// The path of `module` in the hash of a line of the package `home`: the
    /// same whether that package is built alone or for another (D-2538).
    fn neutral(&self, module: ModuleId, home: PackageId) -> Option<String> {
        let info = self.front.modules.get(module)?;
        let path = info.path.to_string();
        Some(if info.package == home && home != PackageId::STD {
            facts::relative(&path)
        } else {
            path
        })
    }

    /// The facts of `module`, from the cache when its source and what it
    /// imports are those of a module it holds.
    fn facts(&self, module: ModuleId) -> Result<Option<Rc<ModuleFacts>>, Ice> {
        if let Some(found) = self.facts.borrow().get(&module) {
            return Ok(found.clone());
        }
        let found = self.read_facts(module)?.map(Rc::new);
        self.facts.borrow_mut().insert(module, found.clone());
        Ok(found)
    }

    fn read_facts(&self, module: ModuleId) -> Result<Option<ModuleFacts>, Ice> {
        let front = self.front;
        let Some(info) = front.modules.get(module) else {
            return Ok(None);
        };
        let std = info.package == PackageId::STD;
        let key = front.cache_store.as_ref().and_then(|(store, reads)| {
            let key = Key::builder(KeyKind::Proofs, store.build_id()).str("facts");
            let key = if std {
                key.str("std").str(&info.path.to_string())
            } else {
                key.str("package").hash(*front.warm_f2.get(&module)?)
            };
            Some((store, *reads, key.finish()))
        });
        if let Some((store, true, key)) = &key
            && let Some(facts) = store
                .get_record(key)
                .and_then(|bytes| ModuleFacts::decode(unsealed(&bytes)?))
        {
            return Ok(Some(facts));
        }
        let facts = if std {
            // Std's bodies are not checked for a package's build, and a proof
            // hashes the same ones.
            let whole = crate::std_cache::checked_std()?;
            whole
                .front
                .modules
                .find(&info.path)
                .and_then(|module| facts_of(&whole.front, module))
        } else {
            if front.checked_quiet(module).is_none() {
                front.check_missed([module])?;
            }
            facts_of(front, module)
        };
        if let (Some(facts), Some((store, _, key))) = (&facts, &key) {
            let _ = store.put_record(key, &sealed(facts.encode()));
        }
        Ok(facts)
    }
}

/// The hash of the line with the word and the number `place` whose proof rests
/// on what `digest` is the digest of. The function's own name and module are
/// in that digest.
fn line_hash(
    version: u32,
    level: VerifyLevel,
    target: Option<Target>,
    (word, number): (&str, u32),
    digest: &Digest,
) -> String {
    let level = match (level, target) {
        (VerifyLevel::First, _) => "first".to_owned(),
        (VerifyLevel::Strict, target) => {
            format!("strict {}", target.unwrap_or(Target::Native))
        }
    };
    let mut out = Vec::new();
    let mut field = |bytes: &[u8]| {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(bytes);
    };
    field(b"cheby.proofs");
    field(&version.to_le_bytes());
    field(level.as_bytes());
    field(word.as_bytes());
    field(&number.to_le_bytes());
    field(digest);
    sha256_hex(&out)
}

/// The name of the item `key`, without the space it is in.
fn name_of(key: &str) -> String {
    key.split_once(':').map_or("", |(_, name)| name).to_owned()
}

/// The facts of the checked module `module` of `front`.
fn facts_of(front: &Frontend, module: ModuleId) -> Option<ModuleFacts> {
    let checked = front.checked_quiet(module)?;
    Some(facts::of_module(
        &checked.thir,
        Naming {
            globals: &front.globals,
            modules: &front.modules,
            set: &front.set,
            own: &checked.interface,
        },
    ))
}

/// The checks of the function or check `f` of a checked module, in the order of
/// their lines.
pub(crate) fn checks_of(front: &Frontend, f: &thir::FnDef) -> Vec<Check> {
    let (Some(body), Some(checked)) = (f.body.as_ref(), front.checked_quiet(f.def.module)) else {
        return Vec::new();
    };
    let naming = Naming {
        globals: &front.globals,
        modules: &front.modules,
        set: &front.set,
        own: &checked.interface,
    };
    checks(body, f.check_of.is_none(), &front.globals.types, &|def| {
        naming.item(def)
    })
}

impl Cache {
    /// What `solver` printed for `query` in an earlier run (D-2354).
    #[must_use]
    pub fn solver_answer(&self, solver: &str, query: &str) -> Option<String> {
        if !self.reads {
            return None;
        }
        let (key, digest) = self.answer_key(solver, query);
        let bytes = self.store.get_record(&key).ok().flatten()?;
        let answer = unsealed(&bytes)?.strip_prefix(&digest)?;
        String::from_utf8(answer.to_vec()).ok()
    }

    /// Keeps `answer`, which `solver` printed for `query`. A failed write is
    /// skipped (D-1129).
    pub fn keep_solver_answer(&self, solver: &str, query: &str, answer: &str) {
        let (key, digest) = self.answer_key(solver, query);
        let mut bytes = digest.to_vec();
        bytes.extend_from_slice(answer.as_bytes());
        let _ = self.store.put_record(&key, &sealed(bytes));
    }

    fn answer_key(&self, solver: &str, query: &str) -> (Key, Digest) {
        let digest = sha256::digest(query.as_bytes());
        let key = Key::builder(KeyKind::Proofs, self.store.build_id())
            .str("answer")
            .str(solver)
            .bytes(&digest)
            .finish();
        (key, digest)
    }
}
