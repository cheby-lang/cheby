//! Tests of `ownership`: the job's state machine with canned documents, on
//! every platform, and with real processes from a shell script that stands
//! in for `cheby`, where processes are run (D-545).

use std::collections::BTreeSet;

use cheby_driver::analysis::{
    FileReport, Report, TextOrigin, TextRange, exact_key, normalized_key,
};

use super::super::child::{COALESCE, ReportFacts};
use super::*;
use crate::child::ownership::{OwnedFile, WireItem};
use crate::child::wire::{FileHash, Front, SCHEMA, Section, Sections, Status, WireHash};

const MAIN: &str = "fn main() {\n}\n";

/// A package directory of its own, emptied first, with [`MAIN`] on disk.
fn package(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cheby_lsp_owned_{}_{name}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    save(&dir, MAIN);
    dir
}

fn main_path(root: &Path) -> PathBuf {
    root.join("src").join("main.cheby")
}

fn save(root: &Path, text: &str) {
    std::fs::write(main_path(root), text).unwrap();
}

fn report(root: &Path, clean: bool) -> Report {
    let file = FileReport {
        text: Arc::from(MAIN),
        origin: TextOrigin::Disk,
        version: None,
        hash: exact_key(MAIN),
        diagnostics: Vec::new(),
    };
    Report {
        files: BTreeMap::from([(main_path(root), Arc::new(file))]),
        held: BTreeSet::new(),
        tool: Vec::new(),
        inputs: Hash128([1; 16]),
        clean,
        substituted: false,
    }
}

/// A document with the facts of one function `name`.
fn document(name: &str) -> Envelope {
    Envelope {
        schema: SCHEMA,
        status: Status::Ok,
        manifest: Some(WireHash(Hash128([7; 16]))),
        files: vec![FileHash {
            path: "src/main.cheby".to_owned(),
            hash: WireHash(normalized_key(MAIN)),
        }],
        front: Some(Front::Clean),
        sections: Sections {
            constants: None,
            ownership: Some(Section::Ok(OwnershipSection {
                files: vec![OwnedFile {
                    path: "src/main.cheby".to_owned(),
                    items: vec![item(name)],
                }],
            })),
        },
    }
}

fn item(name: &str) -> WireItem {
    WireItem::from(&ItemFacts {
        name: name.to_owned(),
        hash: normalized_key(MAIN),
        recursive: false,
        facts: vec![cheby_driver::analysis::Fact {
            range: TextRange::new(0, 2),
            kind: cheby_driver::analysis::FactKind::Alloc {
                built: "`Dot`".to_owned(),
                source: None,
                outcome: cheby_driver::analysis::AllocOutcome::Borrowed,
            },
            place: None,
        }],
        params: Vec::new(),
        drops: Vec::new(),
        captures: Vec::new(),
        mir: None,
    })
}

/// A document of a run over saved files with errors.
fn skipped() -> Envelope {
    Envelope {
        front: Some(Front::Errors),
        sections: Sections {
            constants: None,
            ownership: Some(Section::Skipped {
                reason: "front-end errors".to_owned(),
            }),
        },
        ..document("main")
    }
}

fn with_fixture(root: &Path, documents: &[Envelope]) -> Children {
    let path = root.join("fixture.json");
    std::fs::write(&path, serde_json::to_string(documents).unwrap()).unwrap();
    let mut children = Children::new();
    children.fixture = Some(path);
    children
}

fn env(analyzing: &BTreeSet<PathBuf>) -> ChildEnv<'_> {
    ChildEnv {
        exe: None,
        evaluate: false,
        ownership: true,
        timeout: Duration::from_secs(60),
        target: None,
        progress: true,
        analyzing,
    }
}

/// The functions whose facts `children` holds for `root`.
fn names(children: &Children, root: &Path) -> Vec<String> {
    children
        .memory(root)
        .map_or_default(|facts| facts.items().map(|item| item.name.clone()).collect())
}

/// The first clean report makes a run due at once, whatever
/// `constants.evaluate` says, and its facts are kept by file and name
/// (D-1411, D-1422).
#[test]
fn the_first_clean_report_reads_the_facts() {
    let root = package("first");
    let mut children = with_fixture(&root, &[document("main"), document("other")]);
    let none = BTreeSet::new();
    let now = Instant::now();
    let facts = ReportFacts::PACKAGE;
    children.on_report(
        &root,
        facts.clone(),
        &report(&root, false),
        &env(&none),
        now,
    );
    assert!(!children.busy(&root), "not before a clean report");
    children.on_report(&root, facts.clone(), &report(&root, true), &env(&none), now);
    assert!(children.busy(&root));
    assert_eq!(children.ownership_notice(&root), Some(("waiting", None)));
    children.schedule(&env(&none), now, &mut Outbox::default());
    assert!(!children.busy(&root));
    assert_eq!(names(&children, &root), ["main"]);
    assert_eq!(
        children.ownership_notice(&root),
        Some(("idle", Some("ok: 1 functions, 1 marks")))
    );
    let held = children.memory(&root).unwrap();
    assert!(held.item(&main_path(&root), "main").is_some());
    assert!(held.item(&main_path(&root), "other").is_none());
    // Current while the editor holds the text the run read, and no other
    // module (D-1510).
    let text = |hash| BTreeMap::from([(main_path(&root), hash)]);
    assert!(held.current(&text(normalized_key(MAIN))));
    assert!(!held.current(&text(normalized_key("edited"))));
    let mut more = text(normalized_key(MAIN));
    more.insert(root.join("src").join("new.cheby"), Hash128([2; 16]));
    assert!(!held.current(&more));
    // A later clean report starts none.
    children.on_report(&root, facts, &report(&root, true), &env(&none), now);
    assert!(!children.busy(&root));
}

/// Any save that changes the text on disk makes a run due, also while the
/// report is not clean, and a save of the same text none (D-1411, D-1494).
/// A run over files with errors leaves the old facts and logs nothing.
#[test]
fn a_save_runs_whatever_the_report_says() {
    let root = package("save");
    let mut children = with_fixture(&root, &[document("main"), skipped(), document("other")]);
    let none = BTreeSet::new();
    let t0 = Instant::now();
    children.on_report(
        &root,
        ReportFacts::PACKAGE,
        &report(&root, true),
        &env(&none),
        t0,
    );
    children.schedule(&env(&none), t0, &mut Outbox::default());
    let saved = [main_path(&root)];
    let mut out = Outbox::default();
    children.on_save(&root, &saved, &env(&none), t0, &mut out);
    assert!(!children.busy(&root), "the text the last run read");

    let unclean = ReportFacts {
        disk_unclean: true,
        ..ReportFacts::PACKAGE
    };
    children.on_report(&root, unclean, &report(&root, false), &env(&none), t0);
    save(&root, "fn main( {\n");
    children.on_save(&root, &saved, &env(&none), t0, &mut out);
    let due = t0.checked_add(COALESCE).unwrap();
    assert_eq!(children.deadline(), Some(due));
    children.schedule(&env(&none), due, &mut out);
    assert!(out.effects.is_empty(), "{:?}", out.effects);
    assert_eq!(names(&children, &root), ["main"], "the old facts stay");
    assert_eq!(
        children.ownership_notice(&root),
        Some(("idle", Some("skipped: front-end errors")))
    );

    save(&root, "fn main() {\n  let _ = 1\n}\n");
    children.on_save(&root, &saved, &env(&none), due, &mut out);
    let due = due.checked_add(COALESCE).unwrap();
    children.schedule(&env(&none), due, &mut out);
    assert_eq!(names(&children, &root), ["other"]);
}

/// `cheby.refreshOwnership` and a change of `analysis.target` run again over
/// the same text, and `ownership.enabled` off drops the facts until it is on
/// again (D-1376, D-1378).
#[test]
fn a_refresh_and_the_settings_run_again() {
    let root = package("refresh");
    let mut children = with_fixture(&root, &[document("a"), document("b"), document("c")]);
    let none = BTreeSet::new();
    let now = Instant::now();
    let mut out = Outbox::default();
    children.on_report(
        &root,
        ReportFacts::PACKAGE,
        &report(&root, true),
        &env(&none),
        now,
    );
    children.schedule(&env(&none), now, &mut out);
    children.refresh_ownership(Some(Path::new("/elsewhere")), now);
    assert!(!children.busy(&root), "another package");
    children.refresh_ownership(Some(&root), now);
    assert_eq!(children.deadline(), None, "due at once");
    assert!(children.busy(&root));
    children.schedule(&env(&none), now, &mut out);
    assert_eq!(names(&children, &root), ["b"]);
    children.on_target(&env(&none), now, &mut out);
    children.schedule(&env(&none), now, &mut out);
    assert_eq!(names(&children, &root), ["c"]);

    let off = ChildEnv {
        ownership: false,
        ..env(&none)
    };
    children.on_settings(&off, now, &mut out);
    assert!(children.memory(&root).is_none());
    children.refresh_ownership(None, now);
    assert!(!children.busy(&root), "off");
    children.on_settings(&env(&none), now, &mut out);
    assert!(children.busy(&root));
    children.schedule(&env(&none), now, &mut out);
    assert_eq!(names(&children, &root), ["c"]);
}

/// A single file has no facts (D-1416), and a fixture with no ownership
/// document runs no job.
#[test]
fn a_single_file_runs_no_ownership_job() {
    let root = package("single");
    let none = BTreeSet::new();
    let now = Instant::now();
    let mut children = with_fixture(&root, &[document("main")]);
    let single = ReportFacts::SINGLE_FILE;
    children.on_report(&root, single, &report(&root, true), &env(&none), now);
    assert!(!children.busy(&root));
    assert_eq!(children.ownership_notice(&root), None);
    let mut children = with_fixture(&root, &[]);
    let facts = ReportFacts::PACKAGE;
    children.on_report(&root, facts, &report(&root, true), &env(&none), now);
    assert!(!children.busy(&root));
}

/// With real processes.
#[cfg(unix)]
mod process {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// An executable shell script that stands in for `cheby`.
    fn fake_cheby(root: &Path, body: &str) -> PathBuf {
        let path = root.join("fake-cheby");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn pid(children: &Children, root: &Path) -> Option<u32> {
        match &children.packages.get(root)?.ownership {
            ChildState::Running(running) => Some(running.child.id()),
            ChildState::Idle | ChildState::Waiting { .. } => None,
        }
    }

    fn started(name: &str, body: &str) -> (PathBuf, PathBuf, Children, Instant) {
        let root = package(name);
        let exe = fake_cheby(&root, body);
        let mut children = Children::new();
        children.fixture = None;
        let none = BTreeSet::new();
        let now = Instant::now();
        let env = ChildEnv {
            exe: Some(&exe),
            ..env(&none)
        };
        children.on_report(&root, ReportFacts::PACKAGE, &report(&root, true), &env, now);
        children.schedule(&env, now, &mut Outbox::default());
        assert!(pid(&children, &root).is_some(), "no child runs");
        (root, exe, children, now)
    }

    /// A save during a run leaves the child running, and one more run
    /// follows it; the command line has the job's `-j` (D-1411).
    #[test]
    fn a_save_during_a_run_makes_one_more() {
        let facts = serde_json::to_string(&document("main")).unwrap();
        let (root, exe, mut children, now) = started(
            "again",
            &format!("echo \"$@\" >> args\nsleep 1\ncat <<'END'\n{facts}\nEND"),
        );
        let none = BTreeSet::new();
        let env = ChildEnv {
            exe: Some(&exe),
            ..env(&none)
        };
        let first = pid(&children, &root);
        let saved = [main_path(&root)];
        let mut out = Outbox::default();
        // Saving the text it reads asks for nothing more.
        children.on_save(&root, &saved, &env, now, &mut out);
        save(&root, "fn main() {\n  let _ = 1\n}\n");
        children.on_save(&root, &saved, &env, now, &mut out);
        children.on_save(&root, &saved, &env, now, &mut out);
        assert_eq!(pid(&children, &root), first, "the child was killed");
        let done = |children: &Children| {
            children
                .done()
                .recv_timeout(Duration::from_secs(60))
                .expect("the child's output ended in time")
        };
        let end = done(&children);
        children.on_done(end, now, &mut out);
        assert_eq!(names(&children, &root), ["main"]);
        assert_eq!(children.ownership_notice(&root).unwrap().0, "waiting");
        children.schedule(&env, now, &mut out);
        assert!(pid(&children, &root).is_some_and(|pid| Some(pid) != first));
        let end = done(&children);
        children.on_done(end, now, &mut out);
        assert!(!children.busy(&root), "only one more");
        let args = std::fs::read_to_string(root.join("args")).unwrap();
        assert_eq!(args.lines().count(), 2, "{args}");
        assert!(
            args.starts_with("-j 2 __backend --schema 1 --root "),
            "{args}"
        );
        assert!(
            args.lines().all(|line| line.ends_with(" --want ownership")),
            "{args}"
        );
    }

    /// A run past its time limit is killed, and shown once per session; the
    /// same text starts no other (D-1411, D-1415).
    #[test]
    fn a_run_past_its_limit_is_cut_short() {
        let (root, exe, mut children, now) = started("slow", "exec sleep 300");
        let none = BTreeSet::new();
        let env = ChildEnv {
            exe: Some(&exe),
            ..env(&none)
        };
        let late = now.checked_add(OWNERSHIP_TIMEOUT).unwrap();
        assert_eq!(children.deadline(), Some(late));
        let mut out = Outbox::default();
        children.schedule(&env, late, &mut out);
        assert_eq!(pid(&children, &root), None);
        let shown = |out: &Outbox| {
            out.effects
                .iter()
                .filter(|effect| {
                    matches!(effect, Effect::Notify { method, .. } if *method == "window/showMessage")
                })
                .count()
        };
        assert_eq!(shown(&out), 1);
        children.on_save(&root, &[main_path(&root)], &env, late, &mut out);
        assert!(!children.busy(&root), "the same text");
        children.refresh_ownership(None, late);
        children.schedule(&env, late, &mut out);
        assert!(pid(&children, &root).is_some());
        let later = late.checked_add(OWNERSHIP_TIMEOUT).unwrap();
        children.schedule(&env, later, &mut out);
        assert_eq!(shown(&out), 1, "once per session");
    }
}
