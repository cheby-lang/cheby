//! The ownership job (D-1410, D-1411, D-1416): when its child runs, and the
//! memory facts the server keeps of it (D-1422).
//!
//! The child compiles nothing, so it runs whenever it can: at a session's
//! first clean report, and after every save or watched change that changes
//! the package's text on disk, whatever the report or the unsaved buffers
//! say. A save of unchanged text starts none, as for the constants job
//! (D-1494). A save during a run does not kill it: the run goes on, and one
//! more follows it ([`Running::again`]). Packages do not wait for one
//! another, nor for a constants child or the analysis job. The job is not
//! subject to `constants.evaluate` and runs on Windows too.
//!
//! A run that passes [`OWNERSHIP_TIMEOUT`] or the stdout cap is killed,
//! logged and shown once per session (D-1415). The same text then starts no
//! other run. `cheby.refreshOwnership`, a change of `analysis.target` and
//! turning `ownership.enabled` on do, whatever the text (D-2381).
//!
//! The facts are plain data by path and function name, so they cross
//! generations. Each holds the key of its function's text (D-1422): the
//! features show a fact only where the live function has that key. A fact
//! may also follow from other functions, such as what a callee does with
//! its parameter, so facts are *current* only while the package's module
//! files have the text the run read ([`MemoryFacts::current`], D-1510); any
//! others are said to be as of the last save (D-2378). A run that gives no
//! facts, such as one over saved files with errors, leaves the old ones.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cheby_driver::analysis::{Hash128, ItemFacts, OwnershipOut, Tier};
use lsp_types::MessageType;
use serde_json::{Value, json};

use super::child::{
    ChildDone, ChildEnv, ChildJob, ChildOutcome, ChildState, Children, EditorText, LastRun,
    OWNERSHIP_TIMEOUT, Outbox, PackageChild, Running, STDOUT_CAP, Unusable, absolute,
    canned_documents, disk_key, end_running, millis, spawn, stderr_tail, stop, usable,
};
use super::effects::Effect;
use crate::child::ownership::OwnershipSection;
use crate::child::wire::Envelope;

/// The `$/progress` title of an ownership run.
const OWNERSHIP_TITLE: &str = "Reading memory facts";

/// One package's ownership results, and what decides its next run.
#[derive(Debug, Default)]
pub(crate) struct OwnershipRuns {
    /// The package can run the job: a package, not a single file, with
    /// `ownership.enabled` on and a child to start.
    pub runs: bool,
    /// The session's first clean report made a run due (D-1411).
    pub seen: bool,
    /// The [`disk_key`] the last run started from, whether it gave facts,
    /// failed or was cut short: the same text starts no other.
    pub last_key: Option<Hash128>,
    /// The newest facts, shared with requests. `None` before the first.
    pub facts: Option<Arc<MemoryFacts>>,
    /// How the last run ended.
    pub last: Option<LastRun>,
    /// A run cut short was shown with `window/showMessage` this session
    /// (D-1415).
    pub shown_cut: bool,
}

impl OwnershipRuns {
    /// The `ownership` entry of `cheby/status`: `state`, the job's, with
    /// how the last run ended and what it gave.
    pub(super) fn status(&self, mut state: Value, editor: Option<&dyn EditorText>) -> Value {
        if let Value::Object(map) = &mut state {
            map.insert("runs".to_owned(), json!(self.runs));
            map.insert(
                "last".to_owned(),
                self.last.as_ref().map_or(
                    Value::Null,
                    |last| json!({ "outcome": last.outcome, "tookMs": millis(last.took) }),
                ),
            );
            map.insert(
                "items".to_owned(),
                json!(self.facts.as_ref().map_or(0, |facts| facts.items().count())),
            );
            map.insert(
                "stale".to_owned(),
                json!(
                    self.facts
                        .as_ref()
                        .is_some_and(|facts| editor.is_none_or(|e| !facts.current(e)))
                ),
            );
            map.insert("cutShortShown".to_owned(), json!(self.shown_cut));
        }
        state
    }
}

/// The memory facts of one package's functions, from one run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryFacts {
    /// By module file, then by the function's name.
    files: BTreeMap<PathBuf, BTreeMap<String, ItemFacts>>,
    /// The normalized hash (D-1412) of each module file the run read.
    read: BTreeMap<PathBuf, Hash128>,
}

impl MemoryFacts {
    /// The facts of `section`, whose paths are relative to `root`, with the
    /// hash of each file its run read.
    pub(crate) fn new(
        root: &Path,
        section: OwnershipSection,
        hashes: &BTreeMap<String, Hash128>,
    ) -> Self {
        let out = OwnershipOut::from(section);
        Self {
            files: out
                .modules
                .into_iter()
                .map(|module| {
                    let items = module
                        .items
                        .into_iter()
                        .map(|item| (item.name.clone(), item))
                        .collect();
                    (
                        absolute(root, &crate::child::wire::path_text(&module.path)),
                        items,
                    )
                })
                .collect(),
            read: hashes
                .iter()
                .filter(|(path, _)| path.as_str() != super::MANIFEST)
                .map(|(path, &hash)| (absolute(root, path), hash))
                .collect(),
        }
    }

    /// What the child says of the package at `root` now, in process: for
    /// tests of the features.
    #[cfg(test)]
    pub(crate) fn read(root: &Path) -> Self {
        let envelope = crate::child::answer(crate::child::Args {
            schema: crate::child::wire::SCHEMA,
            root: root.to_path_buf(),
            target: None,
            want: ChildJob::Ownership.want().to_owned(),
            max_text: 0,
            mir: None,
        });
        let (section, hashes) = usable(envelope, "ownership", |s| s.ownership)
            .unwrap_or_else(|unusable| panic!("no facts: {}", unusable.outcome));
        Self::new(root, section, &hashes)
    }

    /// The facts of the function `name` of the module file at `path`.
    pub(crate) fn item(&self, path: &Path, name: &str) -> Option<&ItemFacts> {
        self.files.get(path)?.get(name)
    }

    /// Every function's facts, by file and name.
    pub(crate) fn items(&self) -> impl Iterator<Item = &ItemFacts> {
        self.files.values().flat_map(BTreeMap::values)
    }

    /// Whether `editor` holds the text the run read in every module file,
    /// and no other module file (D-1510): an unused change elsewhere may
    /// change what a callee does with its parameter.
    pub(crate) fn current(&self, editor: &dyn EditorText) -> bool {
        self.read
            .iter()
            .all(|(path, &hash)| editor.hash(path) == Some(hash))
            && editor
                .modules()
                .iter()
                .all(|path| self.read.contains_key(path))
    }

    /// Whether `other` shows the same facts, whatever text each run read.
    pub(super) fn same_marks(&self, other: &Self) -> bool {
        self.files == other.files
    }
}

impl PackageChild {
    /// A report was published, and the package can run the job if `owns`:
    /// the session's first clean one makes a run due at once (D-1411).
    pub(super) fn own_on_report(&mut self, owns: bool, now: Instant) {
        self.owned.runs = owns;
        if owns && self.clean && !self.owned.seen {
            self.owned.seen = true;
            if matches!(self.ownership, ChildState::Idle) {
                self.ownership = ChildState::Waiting { due: now };
            }
        }
    }

    /// The package's text on disk has the key `key` after a save: a run
    /// comes due, or follows the one that runs, when it did not read that
    /// text (D-1411, D-1494).
    pub(super) fn own_on_save(&mut self, key: Hash128, now: Instant) {
        if !self.owned.runs {
            return;
        }
        match &mut self.ownership {
            ChildState::Running(running) => running.again = running.key != key,
            // It reads the disk when it starts.
            ChildState::Waiting { .. } => {}
            ChildState::Idle => {
                if self.owned.last_key != Some(key) {
                    self.ownership = ChildState::Waiting {
                        due: now.checked_add(super::child::COALESCE).unwrap_or(now),
                    };
                }
            }
        }
    }

    /// Makes a run due at once, whatever text the last one read.
    fn own_again(&mut self, now: Instant) {
        self.owned.last_key = None;
        match &mut self.ownership {
            ChildState::Running(running) => running.again = true,
            ChildState::Idle | ChildState::Waiting { .. } => {
                self.ownership = ChildState::Waiting { due: now };
            }
        }
    }

    /// Notes how the last run ended.
    fn own_ended(&mut self, outcome: String, took: Duration) {
        self.owned.last = Some(LastRun { outcome, took });
    }
}

impl Children {
    /// Whether an ownership child can run for a package under `env`: on
    /// every platform (D-1411), with an executable, or canned documents of
    /// this job in place of one.
    pub(super) fn can_own(&self, env: &ChildEnv<'_>) -> bool {
        env.ownership
            && self.fixture.as_ref().map_or_else(
                || env.exe.is_some(),
                |fixture| {
                    canned_documents(fixture, ChildJob::Ownership)
                        .is_ok_and(|documents| !documents.is_empty())
                },
            )
    }

    /// The memory facts of the package at `root`. `None` before its first
    /// run, and where none runs: single-file mode, a std checkout, or
    /// `ownership.enabled` off.
    pub(crate) fn memory(&self, root: &Path) -> Option<Arc<MemoryFacts>> {
        self.packages.get(root)?.owned.facts.clone()
    }

    /// Runs the job again for the package at `root`, or for every package,
    /// whatever text the last run read: `cheby.refreshOwnership` (D-1378).
    pub(crate) fn refresh_ownership(&mut self, root: Option<&Path>, now: Instant) {
        if self.closed {
            return;
        }
        let mut owed = Vec::new();
        for (path, package) in &mut self.packages {
            if package.owned.runs && root.is_none_or(|root| root == path) {
                package.own_again(now);
                owed.push(path.clone());
            }
        }
        for path in owed {
            self.owe_idle(&path);
        }
    }

    /// The settings changed: `ownership.enabled` off kills a running child
    /// and drops the facts, and on makes a run due, at once or at the next
    /// clean report.
    pub(super) fn own_on_settings(&mut self, env: &ChildEnv<'_>, now: Instant, out: &mut Outbox) {
        let can_own = self.can_own(env);
        for package in self.packages.values_mut() {
            let runs = package.is_package && can_own;
            let was = std::mem::replace(&mut package.owned.runs, runs);
            if runs && !was {
                package.owned.last_key = None;
                package.owned.seen = package.clean;
                if package.clean {
                    package.ownership = ChildState::Waiting { due: now };
                }
            } else if !runs {
                if let ChildState::Running(running) = std::mem::take(&mut package.ownership) {
                    end_running(*running, &mut self.progress, "memory facts turned off", out);
                }
                if was {
                    package.owned = OwnershipRuns {
                        shown_cut: package.owned.shown_cut,
                        ..OwnershipRuns::default()
                    };
                }
            }
        }
    }

    /// `analysis.target` changed: a running child reads for the old one, so
    /// it is killed, and a run comes due at once where one was before.
    pub(super) fn own_on_target(&mut self, now: Instant, out: &mut Outbox) {
        for package in self.packages.values_mut() {
            if !package.owned.runs || !package.owned.seen {
                continue;
            }
            if let ChildState::Running(running) = std::mem::take(&mut package.ownership) {
                end_running(*running, &mut self.progress, "the target changed", out);
            }
            package.own_again(now);
        }
    }

    /// Kills what passed its time limit, then starts every due run
    /// (D-1411): one per package, with no other wait.
    pub(super) fn own_schedule(&mut self, env: &ChildEnv<'_>, now: Instant, out: &mut Outbox) {
        let expired: Vec<PathBuf> = self
            .packages
            .iter()
            .filter(|(_, package)| {
                matches!(&package.ownership, ChildState::Running(r) if r.deadline <= now)
            })
            .map(|(root, _)| root.clone())
            .collect();
        for root in expired {
            let detail = format!("its time limit of {} s passed", OWNERSHIP_TIMEOUT.as_secs());
            self.own_cut_short(&root, &detail, now, out);
        }
        let due: Vec<PathBuf> = self
            .packages
            .iter()
            .filter(|(_, package)| {
                matches!(package.ownership, ChildState::Waiting { due } if due <= now)
            })
            .map(|(root, _)| root.clone())
            .collect();
        for root in due {
            self.own_start(&root, env, now, out);
        }
    }

    /// Starts the due run of `root`, unless the last one read the same
    /// text.
    fn own_start(&mut self, root: &Path, env: &ChildEnv<'_>, now: Instant, out: &mut Outbox) {
        let Some(package) = self.packages.get_mut(root) else {
            return;
        };
        package.ownership = ChildState::Idle;
        if !package.owned.runs {
            return;
        }
        let key = disk_key(&package.read);
        if package.owned.last_key == Some(key) {
            return;
        }
        let run = self.next_run;
        if let Some(fixture) = self.fixture.clone() {
            package.owned.last_key = Some(key);
            let outcome = self.canned(&fixture, ChildJob::Ownership);
            self.own_finish(root, outcome, Some(0), Duration::ZERO, out);
            return;
        }
        let Some(exe) = env.exe else {
            return;
        };
        self.next_run = run.saturating_add(1);
        let job = ChildJob::Ownership;
        let child = match spawn(exe, root, job, env.target, run, self.sender()) {
            Ok(child) => child,
            Err(e) => {
                out.effects.push(Effect::log(
                    MessageType::ERROR,
                    format!("cannot start `cheby __backend` for {}: {e}", root.display()),
                ));
                return;
            }
        };
        let (progress, effects) = self.progress.begin(env.progress, OWNERSHIP_TITLE);
        out.effects.extend(effects);
        let Some(package) = self.packages.get_mut(root) else {
            return;
        };
        package.ownership = ChildState::Running(Box::new(Running {
            child,
            run,
            key,
            started: now,
            deadline: now.checked_add(OWNERSHIP_TIMEOUT).unwrap_or(now),
            again: false,
            progress,
        }));
    }

    /// An ownership child's output ended. Output of a run that was killed is
    /// dropped. A save during the run makes one more due at once.
    pub(super) fn own_on_done(&mut self, done: ChildDone, now: Instant, out: &mut Outbox) {
        let Some(package) = self.packages.get_mut(&done.root) else {
            return;
        };
        if !matches!(&package.ownership, ChildState::Running(r) if r.run == done.run) {
            return;
        }
        if matches!(done.outcome, ChildOutcome::TooLarge) {
            let detail = format!("its output passed {} MiB", STDOUT_CAP >> 20);
            self.own_cut_short(&done.root, &detail, now, out);
            return;
        }
        let ChildState::Running(running) = std::mem::take(&mut package.ownership) else {
            return;
        };
        let Running {
            mut child,
            key,
            started,
            again,
            progress,
            ..
        } = *running;
        package.owned.last_key = Some(key);
        if again {
            package.ownership = ChildState::Waiting { due: now };
        }
        let status = match &done.outcome {
            ChildOutcome::Exited { status, .. } => {
                let waited = child.wait().ok().and_then(|s| s.code());
                status.or(waited)
            }
            ChildOutcome::TooLarge | ChildOutcome::Io(_) => {
                stop(&mut child);
                None
            }
        };
        drop(child);
        if let Some(token) = progress {
            out.effects.extend(self.progress.end(token, "done"));
        }
        let took = now.saturating_duration_since(started);
        self.own_finish(&done.root, done.outcome, status, took, out);
    }

    /// Kills the ownership child of `root` that ran too long or wrote too
    /// much: logged, and shown once per session (D-1415).
    fn own_cut_short(&mut self, root: &Path, detail: &str, now: Instant, out: &mut Outbox) {
        let Some(package) = self.packages.get_mut(root) else {
            return;
        };
        let ChildState::Running(running) = std::mem::take(&mut package.ownership) else {
            return;
        };
        package.owned.last_key = Some(running.key);
        if running.again {
            package.ownership = ChildState::Waiting { due: now };
        }
        let took = now.saturating_duration_since(running.started);
        end_running(*running, &mut self.progress, "cut short", out);
        package.own_ended(format!("cut short: {detail}"), took);
        let text = format!(
            "reading the memory facts of {} was cut short",
            root.display()
        );
        out.effects.push(Effect::log(
            MessageType::WARNING,
            format!("{text}: {detail}"),
        ));
        if !package.owned.shown_cut {
            package.owned.shown_cut = true;
            out.effects.push(Effect::show(
                MessageType::WARNING,
                format!("cheby: {text} ({detail}), so memory marks are missing or old."),
            ));
        }
    }

    /// Keeps what a child that ended with `status` after `took` said.
    fn own_finish(
        &mut self,
        root: &Path,
        outcome: ChildOutcome,
        status: Option<i32>,
        took: Duration,
        out: &mut Outbox,
    ) {
        let Some(package) = self.packages.get_mut(root) else {
            return;
        };
        let failure = match outcome {
            ChildOutcome::Exited { stdout, stderr, .. } => match status {
                Some(0) => match Envelope::parse(&stdout) {
                    Ok(envelope) => match usable(envelope, "ownership", |s| s.ownership) {
                        Ok((section, hashes)) => {
                            let facts = MemoryFacts::new(root, section, &hashes);
                            package.own_ended(summary(&facts), took);
                            package.owned.facts = Some(Arc::new(facts));
                            return;
                        }
                        Err(Unusable { log, outcome, .. }) => {
                            package.own_ended(outcome, took);
                            // A save with errors skips the run, which says
                            // nothing worth a line per save.
                            if let Some((MessageType::ERROR, text)) = log {
                                out.effects.push(Effect::log(
                                    MessageType::ERROR,
                                    format!("memory facts of {}: {text}", root.display()),
                                ));
                            }
                            return;
                        }
                    },
                    Err(e) => format!("its output is not a document: {e}"),
                },
                Some(code) => format!("it exited with status {code}{}", stderr_tail(&stderr)),
                None => format!("it was ended by a signal{}", stderr_tail(&stderr)),
            },
            ChildOutcome::Io(e) => format!("reading its output failed: {e}"),
            ChildOutcome::TooLarge => format!("its output passed {} MiB", STDOUT_CAP >> 20),
        };
        package.own_ended(format!("failed: {failure}"), took);
        out.effects.push(Effect::log(
            MessageType::ERROR,
            format!(
                "reading the memory facts of {} failed: {failure}",
                root.display()
            ),
        ));
    }

    /// The parameters of `cheby/ownershipStatus` for `root`, its `root` URI
    /// left out: the job's state, and how its last run ended. `None` for a
    /// package that never ran it.
    pub(crate) fn ownership_notice(&self, root: &Path) -> Option<(&'static str, Option<&str>)> {
        let package = self.packages.get(root)?;
        let last = package.owned.last.as_ref();
        if last.is_none() && matches!(package.ownership, ChildState::Idle) {
            return None;
        }
        Some((
            package.ownership.name(),
            last.map(|last| last.outcome.as_str()),
        ))
    }
}

/// How a run that gave `facts` ended, for `cheby/status`: how many
/// functions it read, and how many places copy or reuse nothing.
fn summary(facts: &MemoryFacts) -> String {
    let marks = facts
        .items()
        .flat_map(|item| &item.facts)
        .filter(|fact| matches!(fact.kind.tier(), Tier::Copy | Tier::Miss))
        .count();
    format!("ok: {} functions, {marks} marks", facts.items().count())
}

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod tests;
