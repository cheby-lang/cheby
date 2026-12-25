//! `cargo xtask nights`: how many nights in a row the nightly jobs were
//! green on `main` (D-2488, D-3233), which M6's exit reads.
//!
//! It asks GitHub, with the `gh` on `PATH`, for the scheduled runs of
//! `nightly.yml` (fuzzing, the sanitizers, the models and the budgets) and of
//! `miri.yml` on `main`, and counts for each the runs from the newest back to
//! the first that did not end in success. A run that has not ended yet is left
//! out. The count is the smaller of the two, since both must be green.
//! `--since` leaves out the runs before a day, for the day from which the exit
//! counts, M6's third checkpoint. `--require` fails below a number of nights.
//!
//! A run that was started again has the result of its last attempt, and the
//! report names it, so that a person can judge whether the first one failed
//! for a reason that a new attempt only hides.

use std::path::Path;
use std::process::Command;

/// The workflows whose nights count.
const WORKFLOWS: [&str; 2] = ["nightly.yml", "miri.yml"];

/// How many runs of each workflow are read, more than any count needs.
const RUNS: &str = "100";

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
    url: String,
}

impl Run {
    fn day(&self) -> &str {
        self.created.get(..10).unwrap_or(&self.created)
    }
}

/// What the runs of one workflow say.
#[derive(Debug, PartialEq, Eq)]
struct Streak<'a> {
    /// The green runs since the last one that was not.
    green: Vec<&'a Run>,
    /// The run that ended the streak before them.
    broken_by: Option<&'a Run>,
}

/// The streak at the end of `runs`, given newest first, from the day `since`.
fn streak<'a>(runs: &'a [Run], since: Option<&str>) -> Streak<'a> {
    let mut green = Vec::new();
    for run in runs {
        if since.is_some_and(|since| run.day() < since) {
            break;
        }
        match run.conclusion.as_deref() {
            None => {}
            Some("success") => green.push(run),
            Some(_) => {
                return Streak {
                    green,
                    broken_by: Some(run),
                };
            }
        }
    }
    Streak {
        green,
        broken_by: None,
    }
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
            let ended = text("status")? == "completed";
            Ok(Run {
                created: text("created_at")?,
                conclusion: if ended {
                    Some(text("conclusion")?)
                } else {
                    None
                },
                attempt: run
                    .get("run_attempt")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or("a run has no `run_attempt`")?,
                url: text("html_url")?,
            })
        })
        .collect::<Result<Vec<Run>, String>>()?;
    runs.sort_by(|a, b| b.created.cmp(&a.created));
    Ok(runs)
}

fn runs_of(root: &Path, workflow: &str) -> Result<Vec<Run>, String> {
    // Not `gh run list`, whose older versions do not know a run's attempts.
    let path = format!(
        "repos/{{owner}}/{{repo}}/actions/workflows/{workflow}/runs\
         ?branch=main&event=schedule&per_page={RUNS}"
    );
    let out = Command::new("gh")
        .current_dir(root)
        .args(["api", &path])
        .output()
        .map_err(|e| format!("gh cannot be run: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "gh api failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let mut nights = usize::MAX;
    for workflow in WORKFLOWS {
        let runs = runs_of(root, workflow)?;
        let streak = streak(&runs, args.since.as_deref());
        nights = nights.min(streak.green.len());
        let from = streak
            .green
            .last()
            .map_or_else(String::new, |run| format!(" since {}", run.day()));
        println!("{workflow}: {} green in a row{from}", streak.green.len());
        if let Some(run) = streak.broken_by {
            println!(
                "  before them {}: {} {}",
                run.day(),
                run.conclusion.as_deref().unwrap_or_default(),
                run.url
            );
        }
        for run in streak.green.iter().filter(|run| run.attempt > 1) {
            println!(
                "  green at attempt {} on {}: {}",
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
    use super::{Run, day, parse, streak};

    fn run(day: &str, conclusion: Option<&str>) -> Run {
        Run {
            created: format!("{day}T10:44:04Z"),
            conclusion: conclusion.map(str::to_owned),
            attempt: 1,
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
        let all = streak(&runs, None);
        assert_eq!(all.green, [&runs[1], &runs[2]]);
        assert_eq!(all.broken_by, Some(&runs[3]));
        let late = streak(&runs, Some("2027-01-04"));
        assert_eq!(late.green, [&runs[1]]);
        assert_eq!(late.broken_by, None);
        assert_eq!(streak(&[], None).green, Vec::<&Run>::new());
    }

    /// The runs are read as GitHub lists them, and sorted newest first.
    // @decisions: D-3233
    #[test]
    fn nights_read_ghs_list() {
        let json = r#"{"total_count":2,"workflow_runs":[
            {"run_attempt":2,"conclusion":"success","created_at":"2026-12-24T10:35:21Z",
             "status":"completed","html_url":"b"},
            {"run_attempt":1,"conclusion":null,"created_at":"2026-12-25T10:44:04Z",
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
