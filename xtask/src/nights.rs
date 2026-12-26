//! `cargo xtask nights`: how many nights in a row the nightly jobs were
//! green on `main` (D-2488, D-3233), which M6's exit reads.
//!
//! It asks GitHub, with the `gh` on `PATH`, for the scheduled runs of
//! `nightly.yml` (fuzzing, the sanitizers, the models and the budgets) and of
//! `miri.yml` on `main`, and counts for each the runs from the newest back to
//! the first that did not end in success. A run that has not ended yet is left
//! out. The count is the smaller of the two, since both must be green.
//! A pause of more than `MAX_PAUSE` days between two runs, or since the newest one,
//! ends the count too, and a shorter one is named (D-3234).
//! `--since` leaves out the runs before a day, for the day from which the exit
//! counts, M6's third checkpoint. `--require` fails below a number of nights.
//!
//! A run that was started again is green only when no job of an earlier
//! attempt had begun and not ended in success, which means that GitHub had no
//! machine for it (D-3235). The fuzzers and the random seeds draw new input at
//! every start, so a new attempt can pass over a bug that the first one found.

use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

/// The workflows whose nights count.
const WORKFLOWS: [&str; 2] = ["nightly.yml", "miri.yml"];

/// How many runs of each workflow are read, more than any count needs.
const RUNS: &str = "100";

/// The most days between two nights in a row. GitHub sometimes drops a
/// scheduled run, which says nothing about the code; a schedule that stood
/// still for longer is not a row of nights.
const MAX_PAUSE: i64 = 3;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Leave out the runs before this day, `YYYY-MM-DD`
    #[arg(long, value_parser = day)]
    since: Option<String>,
    /// Fail when fewer nights in a row were green
    #[arg(long, value_name = "NIGHTS")]
    require: Option<usize>,
}

/// A day as GitHub writes it at the start of a time, so that the two compare
/// as text.
fn day(text: &str) -> Result<String, String> {
    let digits = |part: Option<&str>, len: usize| {
        part.is_some_and(|part| part.len() == len && part.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut parts = text.split('-');
    if digits(parts.next(), 4)
        && digits(parts.next(), 2)
        && digits(parts.next(), 2)
        && parts.next().is_none()
    {
        Ok(text.to_owned())
    } else {
        Err("a day is written YYYY-MM-DD".to_owned())
    }
}

/// One scheduled run.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Run {
    /// When it was created, such as `2026-12-25T10:44:04Z`.
    created: String,
    /// How it ended, or `None` while it runs.
    conclusion: Option<String>,
    /// 1, or more when it was started again.
    attempt: u64,
    /// The job of an earlier attempt that keeps the run from being green.
    failed_before: Option<String>,
    id: u64,
    url: String,
}

impl Run {
    fn day(&self) -> &str {
        self.created.get(..10).unwrap_or(&self.created)
    }

    /// The day as a number of days since 1970-01-01.
    fn number(&self) -> Result<i64, String> {
        let text = day(self.day())?;
        let mut parts = text.split('-').map(str::parse::<i64>);
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) => Ok(day_number(year, month, day)),
            _ => Err(format!("a run has no day: {}", self.created)),
        }
    }
}

/// The days from 1970-01-01 to a day of the Gregorian calendar, from 1970 on.
/// A year is counted from March, so that the leap day is its last.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "`day` checked that the year has four digits, and the month and the day two"
)]
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let leaps = year / 4 - year / 100 + year / 400;
    year * 365 + leaps + (month * 153 + 2) / 5 + day - 1 - 719_468
}

/// Today, in UTC as GitHub's times are.
fn today() -> Result<i64, String> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| format!("the clock is before 1970: {e}"))?;
    i64::try_from(now.as_secs() / 86_400).map_err(|e| e.to_string())
}

/// What ended a streak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End<'a> {
    /// A run that was not green.
    Red(&'a Run),
    /// No run in the days after this one, up to the streak or to today.
    Pause(&'a Run),
}

/// What the runs of one workflow say.
#[derive(Debug, PartialEq, Eq)]
struct Streak<'a> {
    /// The green runs since the end of the streak before them.
    green: Vec<&'a Run>,
    end: Option<End<'a>>,
    /// The runs after which a night has no run.
    skipped: Vec<&'a Run>,
}

/// The streak at the end of `runs`, given newest first, from the day `since`
/// to the day `today`.
fn streak<'a>(runs: &'a [Run], since: Option<&str>, today: i64) -> Result<Streak<'a>, String> {
    let mut streak = Streak {
        green: Vec::new(),
        end: None,
        skipped: Vec::new(),
    };
    let mut later = today;
    for run in runs {
        if since.is_some_and(|since| run.day() < since) {
            break;
        }
        let number = run.number()?;
        if later.saturating_sub(number) > MAX_PAUSE {
            streak.end = Some(End::Pause(run));
            break;
        }
        // Tonight's run may be still to come.
        if later.saturating_sub(number) > 1 {
            streak.skipped.push(run);
        }
        later = number;
        match (run.conclusion.as_deref(), &run.failed_before) {
            (None, None) => {}
            (Some("success"), None) => streak.green.push(run),
            (_, _) => {
                streak.end = Some(End::Red(run));
                break;
            }
        }
    }
    Ok(streak)
}

/// Reads GitHub's list of a workflow's runs, newest first.
fn parse(json: &str) -> Result<Vec<Run>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("gh printed no JSON: {e}"))?;
    let runs = value
        .get("workflow_runs")
        .and_then(serde_json::Value::as_array)
        .ok_or("gh printed no list of runs")?;
    let mut runs = runs
        .iter()
        .map(|run| {
            let text = |key: &str| {
                run.get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("a run has no `{key}`"))
            };
            let number = |key: &str| {
                run.get(key)
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| format!("a run has no `{key}`"))
            };
            let ended = text("status")? == "completed";
            Ok(Run {
                created: text("created_at")?,
                conclusion: if ended {
                    Some(text("conclusion")?)
                } else {
                    None
                },
                attempt: number("run_attempt")?,
                failed_before: None,
                id: number("id")?,
                url: text("html_url")?,
            })
        })
        .collect::<Result<Vec<Run>, String>>()?;
    runs.sort_by(|a, b| b.created.cmp(&a.created));
    Ok(runs)
}

/// The first job of an attempt that began and did not end in success. A job
/// for which GitHub had no machine is `cancelled` with no runner, and one that
/// was stopped at its time limit, which may be a hang, is `cancelled` with one.
fn failed_job(json: &str) -> Result<Option<String>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("gh printed no JSON: {e}"))?;
    let jobs = value
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .ok_or("gh printed no list of jobs")?;
    let total = value.get("total_count").and_then(serde_json::Value::as_u64);
    if jobs.is_empty() || total != u64::try_from(jobs.len()).ok() {
        return Err("gh did not print every job of an attempt".to_owned());
    }
    for job in jobs {
        let text = |key: &str| job.get(key).and_then(serde_json::Value::as_str);
        let no_machine = job.get("runner_id").and_then(serde_json::Value::as_u64) == Some(0);
        match text("conclusion") {
            Some("success" | "skipped") => {}
            Some("cancelled") if no_machine => {}
            _ => {
                return Ok(Some(
                    text("name").unwrap_or("a job without a name").to_owned(),
                ));
            }
        }
    }
    Ok(None)
}

/// What GitHub's API answers for a path under the repository.
fn api(root: &Path, path: &str) -> Result<String, String> {
    let out = Command::new("gh")
        .current_dir(root)
        .args(["api", &format!("repos/{{owner}}/{{repo}}/actions/{path}")])
        .output()
        .map_err(|e| format!("gh cannot be run: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "gh api failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn runs_of(root: &Path, workflow: &str) -> Result<Vec<Run>, String> {
    // Not `gh run list`, whose older versions do not know a run's attempts.
    let mut runs = parse(&api(
        root,
        &format!("workflows/{workflow}/runs?branch=main&event=schedule&per_page={RUNS}"),
    )?)?;
    for run in &mut runs {
        for attempt in 1..run.attempt {
            let path = format!("runs/{}/attempts/{attempt}/jobs?per_page=100", run.id);
            if let Some(job) = failed_job(&api(root, &path)?)? {
                run.failed_before = Some(format!("{job}, attempt {attempt}"));
                break;
            }
        }
    }
    Ok(runs)
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let today = today()?;
    let mut nights = usize::MAX;
    for workflow in WORKFLOWS {
        let runs = runs_of(root, workflow)?;
        let streak = streak(&runs, args.since.as_deref(), today)?;
        nights = nights.min(streak.green.len());
        let from = streak
            .green
            .last()
            .map_or_else(String::new, |run| format!(" since {}", run.day()));
        println!("{workflow}: {} green in a row{from}", streak.green.len());
        match streak.end {
            Some(End::Red(run)) => {
                let why = match &run.failed_before {
                    Some(job) => format!("started again after a failure ({job})"),
                    None => run.conclusion.clone().unwrap_or_default(),
                };
                println!("  before them {}: {why} {}", run.day(), run.url);
            }
            Some(End::Pause(run)) => println!(
                "  before them no run for more than {MAX_PAUSE} days after {}",
                run.day()
            ),
            None => {}
        }
        for run in &streak.skipped {
            println!("  a night without a run after {}", run.day());
        }
        for run in streak.green.iter().filter(|run| run.attempt > 1) {
            println!(
                "  green at attempt {} on {}, had no machine before: {}",
                run.attempt,
                run.day(),
                run.url
            );
        }
    }
    println!("{nights} nights in a row were green in both");
    match args.require {
        Some(required) if nights < required => {
            Err(format!("{required} nights are required (D-2488)"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{End, Run, day, day_number, failed_job, parse, streak};

    fn run(day: &str, conclusion: Option<&str>) -> Run {
        Run {
            created: format!("{day}T10:44:04Z"),
            conclusion: conclusion.map(str::to_owned),
            attempt: 1,
            failed_before: None,
            id: 1,
            url: String::new(),
        }
    }

    /// A red or a cancelled night starts the count again, and a run that has
    /// not ended says nothing.
    // @decisions: D-2488, D-3233
    #[test]
    fn nights_count_from_the_last_red_one() {
        let runs = [
            run("2027-01-05", None),
            run("2027-01-04", Some("success")),
            run("2027-01-03", Some("success")),
            run("2027-01-02", Some("cancelled")),
            run("2027-01-01", Some("success")),
        ];
        let today = day_number(2027, 1, 5);
        let all = streak(&runs, None, today).unwrap();
        assert_eq!(all.green, [&runs[1], &runs[2]]);
        assert_eq!(all.end, Some(End::Red(&runs[3])));
        assert_eq!(all.skipped, Vec::<&Run>::new());
        let late = streak(&runs, Some("2027-01-04"), today).unwrap();
        assert_eq!(late.green, [&runs[1]]);
        assert_eq!(late.end, None);
        assert_eq!(streak(&[], None, today).unwrap().green, Vec::<&Run>::new());
    }

    /// Green runs with a pause between them are not a row of nights, and
    /// neither are runs that ended long ago.
    // @decisions: D-3234
    #[test]
    fn nights_end_at_a_pause() {
        let runs = [
            run("2027-01-09", Some("success")),
            run("2027-01-07", Some("success")),
            run("2027-01-04", Some("success")),
            run("2026-12-31", Some("success")),
        ];
        let now = streak(&runs, None, day_number(2027, 1, 10)).unwrap();
        assert_eq!(now.green, [&runs[0], &runs[1], &runs[2]]);
        assert_eq!(now.end, Some(End::Pause(&runs[3])));
        assert_eq!(now.skipped, [&runs[1], &runs[2]]);
        let stale = streak(&runs, None, day_number(2027, 1, 13)).unwrap();
        assert_eq!(stale.green, Vec::<&Run>::new());
        assert_eq!(stale.end, Some(End::Pause(&runs[0])));
    }

    /// A night that was started again after a failure is red, whatever the new
    /// attempt says, also while it runs.
    // @decisions: D-3235
    #[test]
    fn nights_started_again_after_a_failure_are_red() {
        let today = day_number(2027, 1, 3);
        for conclusion in [Some("success"), None] {
            let mut again = run("2027-01-02", conclusion);
            again.attempt = 2;
            again.failed_before = Some("fuzz (check), attempt 1".to_owned());
            let runs = [run("2027-01-03", Some("success")), again];
            let streak = streak(&runs, None, today).unwrap();
            assert_eq!(streak.green, [&runs[0]]);
            assert_eq!(streak.end, Some(End::Red(&runs[1])));
        }
    }

    /// Only a job that never had a machine is no failure.
    // @decisions: D-3235
    #[test]
    fn nights_tell_a_failure_from_a_missing_machine() {
        let attempt = |jobs: &str| failed_job(&format!(r#"{{"total_count":2,"jobs":[{jobs}]}}"#));
        let good = r#"{"name":"a","conclusion":"success","runner_id":5}"#;
        let job = |conclusion: &str, runner: u64| {
            attempt(&format!(
                r#"{good},{{"name":"b","conclusion":"{conclusion}","runner_id":{runner}}}"#
            ))
        };
        assert_eq!(job("cancelled", 0), Ok(None));
        assert_eq!(job("skipped", 0), Ok(None));
        for (conclusion, runner) in [
            ("failure", 5),
            ("failure", 0),
            ("cancelled", 5),
            ("timed_out", 5),
        ] {
            assert_eq!(
                job(conclusion, runner),
                Ok(Some("b".to_owned())),
                "{conclusion}"
            );
        }
        // A list that GitHub cut short proves nothing.
        assert!(attempt(good).is_err());
        assert!(failed_job(r#"{"total_count":0,"jobs":[]}"#).is_err());
    }

    #[test]
    fn nights_number_the_days() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11_017);
        assert_eq!(day_number(2028, 3, 1).abs_diff(day_number(2028, 2, 28)), 2);
        assert_eq!(day_number(2027, 1, 1).abs_diff(day_number(2026, 12, 31)), 1);
        assert!(run("soon", None).number().is_err());
    }

    /// The runs are read as GitHub lists them, and sorted newest first.
    // @decisions: D-3233
    #[test]
    fn nights_read_ghs_list() {
        let json = r#"{"total_count":2,"workflow_runs":[
            {"id":7,"run_attempt":2,"conclusion":"success","created_at":"2026-12-24T10:35:21Z",
             "status":"completed","html_url":"b"},
            {"id":8,"run_attempt":1,"conclusion":null,"created_at":"2026-12-25T10:44:04Z",
             "status":"in_progress","html_url":"a"}
        ]}"#;
        let runs = parse(json).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].conclusion.as_deref(), runs[0].attempt), (None, 1));
        assert_eq!(runs[1].conclusion.as_deref(), Some("success"));
        assert_eq!((runs[1].day(), runs[1].attempt), ("2026-12-24", 2));
        assert!(parse("{}").is_err());
    }

    #[test]
    fn nights_since_takes_a_day() {
        assert_eq!(day("2027-01-04").as_deref(), Ok("2027-01-04"));
        for wrong in [
            "2027-1-4",
            "2027-01-04T00",
            "tomorrow",
            "2027-01",
            "2027-01-04-1",
        ] {
            assert!(day(wrong).is_err(), "{wrong}");
        }
    }
}
