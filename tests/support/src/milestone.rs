//! Milestones and expected-fail tracking.
//!
//! `tests/milestone` names the milestone in progress. A test whose
//! milestone is earlier must pass. A test of the milestone in progress is
//! pending: it may pass or fail, and the result is only reported. A test
//! of a later milestone must fail, so an unexpected pass is an error and
//! the milestone table in docs/plan/README.md stays accurate (D-288).
//!
//! Strict runs (D-544) are opt-in through three environment variables. Of
//! them CI sets `CHEBY_PENDING` in the jobs that require M6's trials:
//!
//! - `CHEBY_MILESTONE=<Mn>` overrides `tests/milestone` for one run
//!   ([`in_effect`]), so with `M2` every M1 test is required.
//! - `CHEBY_PENDING=require` turns a failing pending test into a failure,
//!   except tests whose name matches a pattern of the file that
//!   `CHEBY_PENDING_ALLOW` names ([`Policy`], [`AllowList`]).
//! - `CHEBY_RT_POISON=1` is set by the harnesses for every `cheby` they
//!   start ([`POISON_ENV`]), so freed objects are poisoned.
//!
//! Under cargo-nextest every trial is a process of its own, so no process
//! sees the whole run. `cargo xtask test` sets `CHEBY_TEST_VERDICTS` to a
//! directory, each harness process writes its pending verdicts there
//! ([`Verdicts::report`]), and `xtask` prints the summary of every harness
//! once nextest ends ([`merged_summary`], D-1556). A failure that is only
//! reported fails nothing, so the summary ends with the distinct reasons
//! ([`reason`]) and how many tests have each (D-3257).
//!
//! Only a test pending because its milestone is the one in progress is
//! made strict ([`Expectation::Pending`]). A test that is pending by a
//! rule that holds at every milestone, such as a `skip-run` example's
//! `cheby test` trial (D-445, D-472), stays report-only
//! ([`Expectation::Tolerated`], D-566). So does a test
//! of a milestone later than `tests/milestone` that the override made
//! pending: `CHEBY_MILESTONE=M2` requires every M1 test, not the M2 ones
//! ([`Setting::expectation`]).
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Overrides `tests/milestone` for one run (D-544).
pub const MILESTONE_ENV: &str = "CHEBY_MILESTONE";
/// `require` makes failing pending tests failures (D-544).
pub const PENDING_ENV: &str = "CHEBY_PENDING";
/// Names the allow list of a strict run (D-544).
pub const PENDING_ALLOW_ENV: &str = "CHEBY_PENDING_ALLOW";
/// Set to `1` for every `cheby` the harnesses start (D-544).
pub const POISON_ENV: &str = "CHEBY_RT_POISON";
/// Names the directory where harness processes write their pending
/// verdicts for `cargo xtask test` to summarize (D-1556).
pub const VERDICTS_ENV: &str = "CHEBY_TEST_VERDICTS";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Milestone {
    M0,
    M1,
    M2,
    M3,
    M4,
    M5,
    M6,
    M7,
}

impl FromStr for Milestone {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.trim() {
            "M0" => Self::M0,
            "M1" => Self::M1,
            "M2" => Self::M2,
            "M3" => Self::M3,
            "M4" => Self::M4,
            "M5" => Self::M5,
            "M6" => Self::M6,
            "M7" => Self::M7,
            other => return Err(format!("unknown milestone `{other}`, expected M0 to M7")),
        })
    }
}

impl fmt::Display for Milestone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Reads the milestone in progress from `tests/milestone`.
///
/// # Errors
///
/// Returns a message if the file cannot be read or names no milestone.
pub fn current(root: &Path) -> Result<Milestone, String> {
    let path = root.join("tests/milestone");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.parse()
}

/// The milestone this run treats as in progress: `CHEBY_MILESTONE` when it
/// is set and not empty, `tests/milestone` otherwise (D-544).
///
/// # Errors
///
/// Returns a message if the variable names no milestone, or if the file
/// is read and cannot be.
pub fn in_effect(root: &Path) -> Result<Milestone, String> {
    with_override(std::env::var_os(MILESTONE_ENV), || current(root))
}

/// The milestones of one run: the one in effect and the one
/// `tests/milestone` names. They differ when `CHEBY_MILESTONE` overrides
/// the file (D-544).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    /// The milestone this run treats as in progress.
    pub current: Milestone,
    /// The milestone `tests/milestone` names.
    pub file: Milestone,
}

impl Setting {
    /// Reads `tests/milestone` and applies `CHEBY_MILESTONE`.
    ///
    /// # Errors
    ///
    /// Returns a message if the file cannot be read or names no milestone,
    /// or if the variable names no milestone.
    pub fn read(root: &Path) -> Result<Self, String> {
        let file = current(root)?;
        let current = with_override(std::env::var_os(MILESTONE_ENV), || Ok(file))?;
        Ok(Self { current, file })
    }

    /// What a test of milestone `test` is expected to do in this run.
    ///
    /// A test that is pending only because the override moved the
    /// milestone in progress past the file's, such as an M2 test in a run
    /// with `CHEBY_MILESTONE=M2` while `tests/milestone` says M1, is
    /// [`Expectation::Tolerated`]: the override makes every test of the
    /// file's milestone required (D-544) and says nothing about the tests
    /// of the next one, which may still fail at the exit of the file's
    /// milestone (D-566).
    #[must_use]
    pub fn expectation(self, test: Milestone) -> Expectation {
        match Expectation::new(test, self.current) {
            Expectation::Pending if test > self.file => Expectation::Tolerated,
            other => other,
        }
    }
}

/// [`in_effect`] with the variable's value passed in.
fn with_override(
    value: Option<OsString>,
    file: impl FnOnce() -> Result<Milestone, String>,
) -> Result<Milestone, String> {
    let Some(value) = value else {
        return file();
    };
    let text = value
        .into_string()
        .map_err(|v| format!("{MILESTONE_ENV}: not valid UTF-8: {}", v.display()))?;
    if text.trim().is_empty() {
        return file();
    }
    text.parse().map_err(|e| format!("{MILESTONE_ENV}: {e}"))
}

/// What a test is expected to do, given its milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expectation {
    /// The milestone is finished: the test must pass.
    Pass,
    /// The milestone is in progress: the result is reported only, or, with
    /// `CHEBY_PENDING=require`, required unless the allow list names it.
    Pending,
    /// Pending by a rule that holds at every milestone, such as a check-only
    /// example before its milestone (D-445) or an example's `cheby test`
    /// trial before its milestone or without its fixture (D-472). Reported
    /// only, even with `CHEBY_PENDING=require`.
    Tolerated,
    /// The milestone is later: the test must fail.
    Fail,
}

impl Expectation {
    #[must_use]
    pub fn new(test: Milestone, current: Milestone) -> Self {
        match test.cmp(&current) {
            std::cmp::Ordering::Less => Self::Pass,
            std::cmp::Ordering::Equal => Self::Pending,
            std::cmp::Ordering::Greater => Self::Fail,
        }
    }

    /// The label shown next to the test name.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Pending | Self::Tolerated => "pending",
            Self::Fail => "xfail",
        }
    }
}

/// The patterns of a `CHEBY_PENDING_ALLOW` file: test names whose failure
/// a strict run still accepts.
///
/// One pattern per line. `#` starts a comment that runs to the end of the
/// line, and blank lines are ignored. The pattern is the first word of
/// what is left; the rest of the line is a note, such as the reason and
/// the gate a carried test must pass by. In a pattern, `*` matches any
/// run of characters (`/` and `:` included), `?` matches one character,
/// and every other character matches itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowList {
    patterns: Vec<String>,
}

impl AllowList {
    /// Parses the text of an allow-list file.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let patterns = text
            .lines()
            .filter_map(|line| {
                let code = line.split_once('#').map_or(line, |(code, _)| code);
                code.split_whitespace().next().map(str::to_owned)
            })
            .collect();
        Self { patterns }
    }

    /// The first pattern that matches `name`, if any.
    #[must_use]
    pub fn matching(&self, name: &str) -> Option<&str> {
        self.patterns
            .iter()
            .find(|p| glob_matches(p, name))
            .map(String::as_str)
    }

    /// The patterns, in file order.
    #[must_use]
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }
}

/// Whether `name` matches the glob `pattern` (`*` and `?`, see
/// [`AllowList`]). Iterative, with one backtracking point per `*`.
fn glob_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0_usize, 0_usize);
    // The position after the last `*` seen, and the name position it was
    // tried at.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                p = p.saturating_add(1);
                star = Some((p, n));
            }
            Some(&c) if c == '?' || name.get(n) == Some(&c) => {
                p = p.saturating_add(1);
                n = n.saturating_add(1);
            }
            _ => match star {
                Some((after, tried)) => {
                    let next = tried.saturating_add(1);
                    star = Some((after, next));
                    p = after;
                    n = next;
                }
                None => return false,
            },
        }
    }
    pattern
        .get(p..)
        .is_some_and(|rest| rest.iter().all(|&c| c == '*'))
}

/// How failing pending tests are judged in this run (D-544).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// `CHEBY_PENDING=require`: a failing pending test fails the run.
    pub require: bool,
    /// The patterns of `CHEBY_PENDING_ALLOW`, used only when `require`.
    pub allow: AllowList,
}

impl Policy {
    /// Reads `CHEBY_PENDING` and `CHEBY_PENDING_ALLOW`. Without them the
    /// policy is D-288's.
    ///
    /// # Errors
    ///
    /// Returns a message for an unknown `CHEBY_PENDING` value or an allow
    /// list that cannot be read.
    pub fn from_env() -> Result<Self, String> {
        Self::from_vars(
            std::env::var_os(PENDING_ENV),
            std::env::var_os(PENDING_ALLOW_ENV).map(PathBuf::from),
        )
    }

    /// [`Policy::from_env`] with the variables' values passed in. An empty
    /// or absent `CHEBY_PENDING`, or `report`, is D-288's behavior;
    /// `require` is strict; anything else is an error, so a typo cannot
    /// make a strict run lenient. The allow list is read only when strict.
    ///
    /// # Errors
    ///
    /// As [`Policy::from_env`].
    pub fn from_vars(pending: Option<OsString>, allow: Option<PathBuf>) -> Result<Self, String> {
        let pending = pending
            .map(|v| {
                v.into_string()
                    .map_err(|v| format!("{PENDING_ENV}: not valid UTF-8: {}", v.display()))
            })
            .transpose()?;
        let require = match pending.as_deref().map(str::trim) {
            None | Some("" | "report") => false,
            Some("require") => true,
            Some(other) => {
                return Err(format!(
                    "{PENDING_ENV}: unknown value `{other}`, expected `require` or `report`"
                ));
            }
        };
        let allow = match allow {
            Some(path) if require && !path.as_os_str().is_empty() => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{PENDING_ALLOW_ENV}: {}: {e}", path.display()))?;
                AllowList::parse(&text)
            }
            _ => AllowList::default(),
        };
        Ok(Self { require, allow })
    }
}

/// What happened to a pending or tolerated test, for the summary.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Passed,
    /// Failed and only reported (D-288, or a tolerated test).
    StillFailing,
    /// Failed in a strict run, and the allow list names it (the pattern).
    Allowed(String),
    /// Failed in a strict run, not on the allow list: the run fails.
    Required,
}

impl Outcome {
    /// The outcome as one field of a verdict file's line ([`Verdicts::write_to`]).
    fn encode(&self) -> String {
        match self {
            Self::Passed => "passed".to_owned(),
            Self::StillFailing => "still-failing".to_owned(),
            Self::Allowed(pattern) => format!("allowed:{pattern}"),
            Self::Required => "required".to_owned(),
        }
    }

    /// The inverse of [`Outcome::encode`].
    fn decode(text: &str) -> Option<Self> {
        Some(match text {
            "passed" => Self::Passed,
            "still-failing" => Self::StillFailing,
            "required" => Self::Required,
            other => Self::Allowed(other.strip_prefix("allowed:")?.to_owned()),
        })
    }

    /// The position of the outcome's group in the summary.
    const fn rank(&self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Allowed(_) => 1,
            Self::Required => 2,
            Self::StillFailing => 3,
        }
    }
}

/// The result of one pending or tolerated test, for the summary.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reported {
    outcome: Outcome,
    /// Why the test failed ([`reason`]), empty for one that passed.
    reason: String,
}

/// The most distinct reasons that a summary prints.
const MAX_REASONS: usize = 20;
/// The most characters of a reason.
const MAX_REASON: usize = 300;

/// Why the test `name` failed, in one line: the first line of `message` and,
/// after a failed command, the first error that it printed. The tests of one
/// cause have one reason, so `<name>` stands for the test's own name, without
/// what follows an `@` (D-3257).
fn reason(name: &str, message: &str) -> String {
    let mut lines = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or("no message");
    let error = lines.find(|line| line.starts_with("error"));
    let mut text = first.to_owned();
    if let Some(error) = error {
        text.push_str(": ");
        text.push_str(error);
    }
    let base = name.split('@').next().unwrap_or(name);
    // A shorter one could be a part of any word.
    if base.len() > 3 {
        text = text.replace(base, "<name>");
    }
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_REASON)
        .collect()
}

/// Turns raw test results into verdicts, and remembers pending results so
/// they can be summarized after the run.
#[derive(Debug, Clone, Default)]
pub struct Verdicts {
    policy: Arc<Policy>,
    pending: Arc<Mutex<Vec<(String, Reported)>>>,
}

impl Verdicts {
    /// Verdicts under `policy`. [`Verdicts::default`] is D-288's policy.
    #[must_use]
    pub fn new(policy: Policy) -> Self {
        Self {
            policy: Arc::new(policy),
            pending: Arc::default(),
        }
    }

    /// Verdicts under the policy of the environment ([`Policy::from_env`]).
    ///
    /// # Errors
    ///
    /// As [`Policy::from_env`].
    pub fn from_env() -> Result<Self, String> {
        Policy::from_env().map(Self::new)
    }

    /// Whether this run is strict (`CHEBY_PENDING=require`).
    #[must_use]
    pub fn strict(&self) -> bool {
        self.policy.require
    }

    /// Turns the raw `result` of a test into its verdict.
    ///
    /// # Errors
    ///
    /// Returns a message if a test that must pass failed, a test that must
    /// fail passed, or, in a strict run, a pending test failed and the
    /// allow list does not name it.
    pub fn judge(
        &self,
        name: &str,
        milestone: Milestone,
        expectation: Expectation,
        result: Result<(), String>,
    ) -> Result<(), String> {
        match (expectation, result) {
            (Expectation::Pass, result) => result,
            (Expectation::Pending | Expectation::Tolerated, Ok(())) => {
                self.record(name, Outcome::Passed, "");
                Ok(())
            }
            (Expectation::Tolerated, Err(message)) => {
                self.record(name, Outcome::StillFailing, &message);
                Ok(())
            }
            (Expectation::Pending, Err(message)) => {
                if !self.policy.require {
                    self.record(name, Outcome::StillFailing, &message);
                    return Ok(());
                }
                if let Some(pattern) = self.policy.allow.matching(name) {
                    self.record(name, Outcome::Allowed(pattern.to_owned()), &message);
                    return Ok(());
                }
                self.record(name, Outcome::Required, &message);
                Err(format!(
                    "`{name}` is pending ({milestone} is in progress) and failed; \
                     {PENDING_ENV}=require makes that a failure, and no pattern of \
                     {PENDING_ALLOW_ENV} names it\n{message}"
                ))
            }
            (Expectation::Fail, Ok(())) => Err(format!(
                "unexpected pass: `{name}` is marked for {milestone}, which has not started. \
                 Move it to an earlier milestone if it now works as intended."
            )),
            (Expectation::Fail, Err(_)) => Ok(()),
        }
    }

    fn record(&self, name: &str, outcome: Outcome, message: &str) {
        let reason = if outcome == Outcome::Passed {
            String::new()
        } else {
            reason(name, message)
        };
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((name.to_owned(), Reported { outcome, reason }));
    }

    /// Prints how many pending tests passed, then lists the pending tests
    /// that passed, the failures the allow list accepted, the failures a
    /// strict run rejected, the failures that are only reported, and why
    /// they failed.
    /// When `CHEBY_TEST_VERDICTS` names a directory, also writes the
    /// verdicts there for `cargo xtask test` (D-1556); a file that cannot
    /// be written is reported on standard error and fails nothing.
    pub fn report(&self, what: &str) {
        print!("{}", self.summary(what));
        if let Some(dir) = std::env::var_os(VERDICTS_ENV).filter(|v| !v.is_empty())
            && let Err(message) = self.write_to(Path::new(&dir), what)
        {
            eprintln!("{VERDICTS_ENV}: {message}");
        }
    }

    /// The text [`Verdicts::report`] prints, empty when nothing was pending.
    #[must_use]
    pub fn summary(&self, what: &str) -> String {
        summarize(what, self.policy.require, self.recorded())
    }

    /// The pending verdicts recorded so far.
    fn recorded(&self) -> Vec<(String, Reported)> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Writes the recorded verdicts to a new file in `dir`, one line each:
    /// `what`, `strict` or `lenient`, the outcome, the test's name and the
    /// reason, separated by tabs. Nothing is written when nothing was pending.
    ///
    /// # Errors
    ///
    /// Returns a message if a field holds a tab or a line break, or if the
    /// file cannot be written.
    pub fn write_to(&self, dir: &Path, what: &str) -> Result<(), String> {
        use std::fmt::Write as _;
        let recorded = self.recorded();
        if recorded.is_empty() {
            return Ok(());
        }
        let mode = if self.policy.require {
            "strict"
        } else {
            "lenient"
        };
        let mut text = String::new();
        for (name, Reported { outcome, reason }) in &recorded {
            let outcome = outcome.encode();
            if [what, name.as_str(), outcome.as_str()]
                .iter()
                .any(|field| field.contains(['\t', '\n', '\r']))
            {
                return Err(format!("`{name}`: a tab or a line break in a verdict"));
            }
            let _ = writeln!(text, "{what}\t{mode}\t{outcome}\t{name}\t{reason}");
        }
        let file = crate::cache::FreshDir::create_in(dir, "verdicts")?;
        let path = file.path().join("verdicts.tsv");
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        // The directory outlives this process: `xtask` reads and deletes it.
        file.keep();
        Ok(())
    }
}

/// The summary of one harness's pending verdicts: how many passed, then
/// the tests grouped by outcome and sorted by name, then the reasons of the
/// failures. Empty when nothing was pending.
fn summarize(what: &str, strict: bool, mut pending: Vec<(String, Reported)>) -> String {
    use std::fmt::Write as _;
    if pending.is_empty() {
        return String::new();
    }
    // Grouped by outcome, in the order of `Outcome`, then by name.
    pending.sort_by(|(a, x), (b, y)| {
        let ranks = x.outcome.rank().cmp(&y.outcome.rank());
        ranks.then_with(|| a.cmp(b))
    });
    let passed = pending
        .iter()
        .filter(|(_, reported)| reported.outcome == Outcome::Passed)
        .count();
    let mut out = String::new();
    let mode = if strict {
        format!(" ({PENDING_ENV}=require)")
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "pending {what}{mode}: {passed} of {} pass",
        pending.len()
    );
    for (name, reported) in &pending {
        let _ = match &reported.outcome {
            Outcome::Passed => writeln!(out, "  passed: {name}"),
            Outcome::Allowed(pattern) => {
                writeln!(out, "  allowed failure: {name} (allowed by `{pattern}`)")
            }
            Outcome::Required => writeln!(out, "  required, failed: {name}"),
            Outcome::StillFailing => writeln!(out, "  still failing: {name}"),
        };
    }
    out.push_str(&reasons(&pending));
    out
}

/// The distinct reasons of the failures in `pending` with how many tests have
/// each, the most frequent first (D-3257). Empty when all passed.
fn reasons(pending: &[(String, Reported)]) -> String {
    use std::fmt::Write as _;
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for (_, reported) in pending {
        if reported.outcome != Outcome::Passed {
            let count = counts.entry(&reported.reason).or_default();
            *count = count.saturating_add(1);
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    // The sort is stable: reasons of one count stay in the map's order.
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let mut out = String::new();
    for (reason, count) in counts.iter().take(MAX_REASONS) {
        let _ = writeln!(out, "  reason of {count}: {reason}");
    }
    let more = counts.len().saturating_sub(MAX_REASONS);
    if more > 0 {
        let _ = writeln!(out, "  and {more} more reasons");
    }
    out
}

/// The harnesses in the order their summaries are printed; another `what`
/// follows them, sorted.
const HARNESS_ORDER: [&str; 4] = ["examples", "UI tests", "REPL transcripts", "LSP trials"];

/// The summary of every verdict file that harness processes wrote under
/// `dir` ([`Verdicts::write_to`]): one block per harness, as one harness
/// process would print it after a whole run (D-544, D-1556). A trial
/// that nextest retried counts once, as passed if any attempt passed.
///
/// # Errors
///
/// Returns a message if `dir` or a file in it cannot be read, or if a line
/// is not a verdict.
pub fn merged_summary(dir: &Path) -> Result<String, String> {
    use std::collections::BTreeMap;
    let read_dir = |path: &Path| {
        let mut entries = std::fs::read_dir(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        entries.sort();
        Ok::<_, String>(entries)
    };
    // what -> (strict, name -> result). Each attempt of a trial is a
    // process with a file of its own, and nextest passes a retried trial
    // when any attempt passes, so a pass wins over a failure.
    let mut harnesses: BTreeMap<String, (bool, BTreeMap<String, Reported>)> = BTreeMap::new();
    for sub in read_dir(dir)? {
        let path = sub.join("verdicts.tsv");
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for line in text.lines() {
            let fields: Vec<&str> = line.splitn(5, '\t').collect();
            let [what, mode, outcome, name, reason] = fields.as_slice() else {
                return Err(format!("{}: not a verdict: `{line}`", path.display()));
            };
            let outcome = Outcome::decode(outcome)
                .ok_or_else(|| format!("{}: unknown outcome in `{line}`", path.display()))?;
            let reported = Reported {
                outcome,
                reason: (*reason).to_owned(),
            };
            let entry = harnesses.entry((*what).to_owned()).or_default();
            entry.0 |= *mode == "strict";
            let slot = entry
                .1
                .entry((*name).to_owned())
                .or_insert_with(|| reported.clone());
            if reported.outcome == Outcome::Passed {
                *slot = reported;
            }
        }
    }
    let mut order: Vec<&String> = harnesses.keys().collect();
    order.sort_by_key(|what| {
        (
            HARNESS_ORDER
                .iter()
                .position(|h| h == what)
                .unwrap_or(HARNESS_ORDER.len()),
            (*what).clone(),
        )
    });
    Ok(order
        .into_iter()
        .filter_map(|what| {
            let (strict, verdicts) = harnesses.get(what)?;
            Some(summarize(
                what,
                *strict,
                verdicts.clone().into_iter().collect(),
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expectations_follow_the_current_milestone() {
        assert_eq!(
            Expectation::new(Milestone::M0, Milestone::M1),
            Expectation::Pass
        );
        assert_eq!(
            Expectation::new(Milestone::M1, Milestone::M1),
            Expectation::Pending
        );
        assert_eq!(
            Expectation::new(Milestone::M2, Milestone::M1),
            Expectation::Fail
        );
    }

    #[test]
    fn unexpected_pass_is_an_error() {
        let v = Verdicts::default();
        assert!(
            v.judge("a", Milestone::M2, Expectation::Fail, Ok(()))
                .is_err()
        );
        assert!(
            v.judge("a", Milestone::M2, Expectation::Fail, Err("x".into()))
                .is_ok()
        );
        assert!(
            v.judge("a", Milestone::M1, Expectation::Pending, Err("x".into()))
                .is_ok()
        );
        assert!(
            v.judge("a", Milestone::M0, Expectation::Pass, Err("x".into()))
                .is_err()
        );
    }

    #[test]
    fn parses_milestones() {
        assert_eq!("M3\n".parse::<Milestone>(), Ok(Milestone::M3));
        assert!("M8".parse::<Milestone>().is_err());
    }

    #[test]
    fn the_override_wins_over_the_file() {
        let file = || Ok(Milestone::M1);
        assert_eq!(with_override(None, file), Ok(Milestone::M1));
        assert_eq!(with_override(Some("M2".into()), file), Ok(Milestone::M2));
        assert_eq!(with_override(Some(" M3\n".into()), file), Ok(Milestone::M3));
        // An empty value is no override.
        assert_eq!(
            with_override(Some(String::new().into()), file),
            Ok(Milestone::M1)
        );
        let err = with_override(Some("M9".into()), file).unwrap_err();
        assert!(
            err.starts_with("CHEBY_MILESTONE: unknown milestone `M9`"),
            "{err}"
        );
        // The file is not read when the override is set.
        let unreadable = || Err("no file".to_owned());
        assert_eq!(
            with_override(Some("M2".into()), unreadable),
            Ok(Milestone::M2)
        );
        assert!(with_override(None, unreadable).is_err());
    }

    #[test]
    fn with_m2_every_m1_test_is_required() {
        let current = with_override(Some("M2".into()), || Ok(Milestone::M1)).unwrap();
        assert_eq!(Expectation::new(Milestone::M1, current), Expectation::Pass);
        let v = Verdicts::default();
        assert!(
            v.judge(
                "a",
                Milestone::M1,
                Expectation::new(Milestone::M1, current),
                Err("x".into())
            )
            .is_err()
        );
    }

    /// Gate 6 runs `CHEBY_MILESTONE=M2 CHEBY_PENDING=require` with an empty
    /// allow list. M1 tests must pass, while M2 tests, such as the
    /// check-only examples that still report E0038 at M1's exit (D-477),
    /// are only reported.
    #[test]
    fn the_override_requires_only_the_file_milestone() {
        let setting = Setting {
            current: Milestone::M2,
            file: Milestone::M1,
        };
        assert_eq!(setting.expectation(Milestone::M1), Expectation::Pass);
        assert_eq!(setting.expectation(Milestone::M2), Expectation::Tolerated);
        assert_eq!(setting.expectation(Milestone::M3), Expectation::Fail);
        let strict = Verdicts::new(Policy {
            require: true,
            allow: AllowList::parse("# empty\n"),
        });
        assert!(
            strict
                .judge(
                    "005_prime_sieve",
                    Milestone::M2,
                    setting.expectation(Milestone::M2),
                    Err("E0038".into())
                )
                .is_ok()
        );
        assert!(
            strict
                .judge(
                    "001_hello_world",
                    Milestone::M1,
                    setting.expectation(Milestone::M1),
                    Err("x".into())
                )
                .is_err()
        );
        // Without an override, the milestone in progress stays strict.
        let plain = Setting {
            current: Milestone::M1,
            file: Milestone::M1,
        };
        assert_eq!(plain.expectation(Milestone::M1), Expectation::Pending);
        assert_eq!(plain.expectation(Milestone::M2), Expectation::Fail);
    }

    #[test]
    fn pending_values_are_checked() {
        let none = Policy::from_vars(None, None).unwrap();
        assert!(!none.require);
        assert!(!Policy::from_vars(Some("".into()), None).unwrap().require);
        assert!(
            !Policy::from_vars(Some("report".into()), None)
                .unwrap()
                .require
        );
        assert!(
            Policy::from_vars(Some("require".into()), None)
                .unwrap()
                .require
        );
        let err = Policy::from_vars(Some("requre".into()), None).unwrap_err();
        assert!(err.contains("unknown value `requre`"), "{err}");
    }

    #[test]
    fn the_allow_list_is_read_only_when_strict() {
        let missing = PathBuf::from("/nonexistent/cheby/carried.txt");
        // Not strict: the file is never opened.
        let lenient = Policy::from_vars(None, Some(missing.clone())).unwrap();
        assert_eq!(lenient.allow, AllowList::default());
        // Strict: a missing file is an error, not an empty list.
        let err = Policy::from_vars(Some("require".into()), Some(missing)).unwrap_err();
        assert!(err.starts_with("CHEBY_PENDING_ALLOW: "), "{err}");

        let dir = std::env::temp_dir().join(format!("cheby-allow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("carried.txt");
        std::fs::write(&file, "# carried\n002_greet  # W2-E, gate 2\n").unwrap();
        let strict = Policy::from_vars(Some("require".into()), Some(file)).unwrap();
        assert_eq!(strict.allow.patterns(), ["002_greet"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn allow_lists_have_comments_and_notes() {
        let list = AllowList::parse(
            "# The carried list.\n\
             \n\
             002_greet          # W2-E: needs env::args (gate 2)\n\
             \t05-expressions/case/*   W2-B decision trees, gate 2\n\
             #006_game_of_life\n\
             ???_two_sum::test\n",
        );
        assert_eq!(
            list.patterns(),
            ["002_greet", "05-expressions/case/*", "???_two_sum::test"]
        );
        assert_eq!(list.matching("002_greet"), Some("002_greet"));
        assert_eq!(list.matching("002_greet::test"), None);
        assert_eq!(list.matching("006_game_of_life"), None);
        assert_eq!(
            list.matching("05-expressions/case/nested/deep"),
            Some("05-expressions/case/*")
        );
        assert_eq!(
            list.matching("024_two_sum::test"),
            Some("???_two_sum::test")
        );
        assert_eq!(list.matching("24_two_sum::test"), None);
    }

    #[test]
    fn globs() {
        assert!(glob_matches("*", ""));
        assert!(glob_matches("*", "anything/at::all"));
        assert!(glob_matches("a*b*c", "a__b__b__c"));
        assert!(glob_matches("*::test", "001_hello_world::test"));
        assert!(!glob_matches("*::test", "001_hello_world"));
        assert!(glob_matches("0??_*", "012_shapes"));
        assert!(!glob_matches("0??_*", "12_shapes"));
        assert!(!glob_matches("abc", "abcd"));
        assert!(!glob_matches("abcd", "abc"));
        assert!(glob_matches("abc**", "abc"));
        assert!(glob_matches("é?", "éé"));
    }

    #[test]
    fn strict_runs_require_pending_tests_except_allowed_ones() {
        let policy = Policy {
            require: true,
            allow: AllowList::parse("002_*\n"),
        };
        let v = Verdicts::new(policy);
        assert!(v.strict());
        let pending = Expectation::Pending;
        assert!(v.judge("001_a", Milestone::M1, pending, Ok(())).is_ok());
        assert!(
            v.judge("002_b", Milestone::M1, pending, Err("boom".into()))
                .is_ok()
        );
        let err = v
            .judge("003_c", Milestone::M1, pending, Err("boom".into()))
            .unwrap_err();
        assert!(
            err.contains("CHEBY_PENDING=require") && err.ends_with("\nboom"),
            "{err}"
        );
        // A tolerated test is never made strict.
        assert!(
            v.judge(
                "020_d::test",
                Milestone::M3,
                Expectation::Tolerated,
                Err("x".into())
            )
            .is_ok()
        );
        // The allow list does not cover tests that must pass or fail.
        assert!(
            v.judge("002_e", Milestone::M0, Expectation::Pass, Err("x".into()))
                .is_err()
        );
        assert!(
            v.judge("002_f", Milestone::M2, Expectation::Fail, Ok(()))
                .is_err()
        );
        assert_eq!(
            v.summary("examples"),
            "pending examples (CHEBY_PENDING=require): 1 of 4 pass\n  \
             passed: 001_a\n  \
             allowed failure: 002_b (allowed by `002_*`)\n  \
             required, failed: 003_c\n  \
             still failing: 020_d::test\n  \
             reason of 2: boom\n  \
             reason of 1: x\n"
        );
    }

    #[test]
    fn default_runs_only_report() {
        let v = Verdicts::default();
        assert!(!v.strict());
        assert_eq!(v.summary("UI tests"), "");
        assert!(
            v.judge("b", Milestone::M1, Expectation::Pending, Err("x".into()))
                .is_ok()
        );
        assert!(
            v.judge("a", Milestone::M1, Expectation::Pending, Ok(()))
                .is_ok()
        );
        assert_eq!(
            v.summary("UI tests"),
            "pending UI tests: 1 of 2 pass\n  passed: a\n  still failing: b\n  \
             reason of 1: x\n"
        );
    }

    /// A summary counts the tests of each reason, whatever their names, and
    /// a failed command's reason has the error that it printed.
    // @decisions: D-3257
    #[test]
    fn a_summary_says_why_pending_tests_failed() {
        let v = Verdicts::default();
        let fail = |name: &str, message: &str| {
            v.judge(
                name,
                Milestone::M1,
                Expectation::Pending,
                Err(message.into()),
            )
            .unwrap();
        };
        for name in [
            "001_hello@cross=a",
            "001_hello@cross=b",
            "002_greet@cross=a",
        ] {
            let base = name.split('@').next().unwrap();
            fail(
                name,
                &format!("`cheby build` failed in {base}\nstderr:\nwarning: w\nerror: no\tpack\n"),
            );
        }
        fail("003_fizzbuzz", "");
        assert_eq!(
            v.summary("examples"),
            "pending examples: 0 of 4 pass\n  \
             still failing: 001_hello@cross=a\n  \
             still failing: 001_hello@cross=b\n  \
             still failing: 002_greet@cross=a\n  \
             still failing: 003_fizzbuzz\n  \
             reason of 3: `cheby build` failed in <name>: error: no pack\n  \
             reason of 1: no message\n"
        );
        let dir = crate::cache::FreshDir::create("cheby-verdicts-test").unwrap();
        v.write_to(dir.path(), "examples").unwrap();
        assert_eq!(merged_summary(dir.path()).unwrap(), v.summary("examples"));

        let many = Verdicts::default();
        for n in 0..=MAX_REASONS {
            let result = Err(format!("reason {n}"));
            many.judge("a", Milestone::M1, Expectation::Pending, result)
                .unwrap();
        }
        assert!(many.summary("examples").ends_with("  and 1 more reasons\n"));
    }

    /// D-1556: verdicts written by several processes, one trial each, read
    /// back as one summary per harness, in the harnesses' order; a pass on
    /// a retry wins over the failed attempt.
    #[test]
    fn verdict_files_merge_into_one_summary() {
        let dir = crate::cache::FreshDir::create("cheby-verdicts-test").unwrap();
        let write = |what: &str, name: &str, result: Result<(), String>| {
            let v = Verdicts::default();
            v.judge(name, Milestone::M1, Expectation::Pending, result)
                .unwrap();
            v.write_to(dir.path(), what).unwrap();
        };
        write("UI tests", "b", Err("x".into()));
        write("examples", "002_b", Ok(()));
        write("UI tests", "a", Ok(()));
        write("examples", "001_a", Err("x".into()));
        write("examples", "001_a", Ok(()));
        // A process with nothing pending writes no file.
        Verdicts::default()
            .write_to(dir.path(), "LSP trials")
            .unwrap();
        assert_eq!(
            merged_summary(dir.path()).unwrap(),
            "pending examples: 2 of 2 pass\n  passed: 001_a\n  passed: 002_b\n\
             pending UI tests: 1 of 2 pass\n  passed: a\n  still failing: b\n  \
             reason of 1: x\n"
        );
    }

    #[test]
    fn a_strict_verdict_file_keeps_its_mode() {
        let dir = crate::cache::FreshDir::create("cheby-verdicts-test").unwrap();
        let v = Verdicts::new(Policy::from_vars(Some("require".into()), None).unwrap());
        assert!(
            v.judge("a", Milestone::M1, Expectation::Pending, Err("x".into()))
                .is_err()
        );
        v.write_to(dir.path(), "REPL transcripts").unwrap();
        assert_eq!(
            merged_summary(dir.path()).unwrap(),
            "pending REPL transcripts (CHEBY_PENDING=require): 0 of 1 pass\n  \
             required, failed: a\n  \
             reason of 1: x\n"
        );
    }
}
