//! `cargo xtask bench-budgets [--rounds N] [--quick] [--only PARTS] [--cheby
//! PATH] [--json OUT] [--summary FILE]`: the compile-speed budgets, read and
//! enforced (D-2483). `nightly.yml`'s `budgets` job runs it on the reference
//! runner (D-1035, D-2664), and it fails when a budget is missed.
//! `bench-compile` stays the report, and this command is the gate.
//!
//! It takes three readings, each the median of five rounds (D-2662):
//!
//! - latency (D-1315): D-974's rounds, run by `bench_oqp11.rs`'s
//!   [`oqp11`](crate::bench_oqp11::oqp11): `bench/gen`'s `wide` and `deep`
//!   projects of 1M lines with seed 1, a cold `cheby run`, then five edits
//!   of one function body and five of `main`'s body, each followed by
//!   `cheby run`. Each of the four medians is read against its shape's
//!   number: 0.65 s for `wide`, 6.5 s for `deep`;
//! - throughput (D-1316): `xtask bench-build --jobs 1`, the in-memory path,
//!   five times on each project of `bench-compile --shapes 100k,1m`
//!   (`small`, `large` and `wide` at 100k lines, `large` and `wide` at
//!   1M), each project's lines over the median time at least 20,000 lines
//!   per second. The default thread count runs in the same rounds, and its
//!   speedup is reported, never judged, since D-644 keeps no floor for it;
//! - the release-to-debug ratio (D-267, D-2663): `cheby build -o` and
//!   `cheby build --release -o` of `bench/gen`'s `deep` project of 100k
//!   lines with seed 1, whose `main` reaches every module, each build on
//!   a fresh cache that a build of the same profile of another project
//!   (`small`, 10k lines, seed 2) filled with std's records first. A round
//!   takes one build of each profile, and the ratio of the two medians is
//!   read against three. The same builds on an empty cache, std's first use
//!   inside them, are reported beside it, never judged.
//!
//! `--rounds` other than five, or `--quick` (10k-line projects), makes a
//! check of the command, not a reading: every verdict is `not judged`, and
//! no miss fails it. `--only latency,throughput,ratio` picks readings. The
//! numbers come from an optimized toolchain: the command re-runs itself with
//! `--release` when it was built without optimizations, and times the
//! release `cheby`. Its projects go to `target/bench-budgets`, removed when
//! the readings are taken.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_bench_gen::{Config, Shape};
use serde_json::{Value, json};

/// The command's options.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The `cheby` binary to time, instead of building one
    #[arg(long)]
    cheby: Option<PathBuf>,
    /// Rounds of every reading; the budgets are judged only on five
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u16).range(1..))]
    rounds: u16,
    /// Projects of 10k lines: a check of the command, judged against nothing
    #[arg(long)]
    quick: bool,
    /// Only these readings: `latency`, `throughput` or `ratio`
    #[arg(long, value_delimiter = ',', value_enum)]
    only: Vec<Part>,
    /// Write the readings and the verdicts as JSON to this file
    #[arg(long)]
    json: Option<PathBuf>,
    /// Append the Markdown tables to this file, such as `$GITHUB_STEP_SUMMARY`
    #[arg(long)]
    summary: Option<PathBuf>,
}

/// One of the three readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Part {
    /// D-1315's edit-to-run latencies.
    Latency,
    /// D-1316's lines per second per core.
    Throughput,
    /// D-267's release-to-debug ratio.
    Ratio,
}

impl Part {
    /// Every reading, in the order they run.
    const ALL: [Self; 3] = [Self::Ratio, Self::Throughput, Self::Latency];

    /// The name `--only` takes.
    const fn name(self) -> &'static str {
        match self {
            Self::Latency => "latency",
            Self::Throughput => "throughput",
            Self::Ratio => "ratio",
        }
    }
}

/// The rounds of a reading the budgets are judged on (D-2483).
const ROUNDS: usize = 5;

/// The lines of D-974's projects.
const LATENCY_LINES: usize = 1_000_000;

/// D-1315's numbers: `wide`'s and `deep`'s latency, in milliseconds.
const LATENCY_MS: [(&str, u64); 2] = [("wide", 650), ("deep", 6_500)];

/// D-974's two edits, by their name in `oqp11`'s JSON.
const EDITS: [(&str, &str); 2] = [("body_edit", "one body"), ("main_edit", "`main`")];

/// D-1316's projects: those of `bench-compile --shapes 100k,1m`, the rows
/// its readings came from.
const THROUGHPUT_PROJECTS: [(usize, Shape); 5] = [
    (100_000, Shape::Small),
    (100_000, Shape::Large),
    (100_000, Shape::Wide),
    (1_000_000, Shape::Large),
    (1_000_000, Shape::Wide),
];

/// D-1316's number, in lines per second per core.
const THROUGHPUT_FLOOR: f64 = 20_000.0;

/// The project of D-267's ratio (D-2663).
const RATIO_PROJECT: (usize, Shape) = (100_000, Shape::Deep);

/// D-267's limit.
const RATIO_LIMIT: f64 = 3.0;

/// The lines of every project under `--quick`.
const QUICK_LINES: usize = 10_000;

/// The projects of the throughput reading.
fn throughput_projects(quick: bool) -> Vec<(usize, Shape)> {
    if quick {
        vec![(QUICK_LINES, Shape::Small), (QUICK_LINES, Shape::Wide)]
    } else {
        THROUGHPUT_PROJECTS.to_vec()
    }
}

/// The project of the ratio reading.
const fn ratio_project(quick: bool) -> (usize, Shape) {
    if quick {
        (QUICK_LINES, RATIO_PROJECT.1)
    } else {
        RATIO_PROJECT
    }
}

/// The lines of the latency reading's projects.
const fn latency_lines(quick: bool) -> usize {
    if quick { QUICK_LINES } else { LATENCY_LINES }
}

/// What the readings found.
#[derive(Debug, Default)]
struct Reading {
    /// `oqp11`'s object (plan §2.1), when read.
    latency: Option<Value>,
    throughput: Option<Vec<Throughput>>,
    ratio: Option<Ratio>,
}

/// One project's throughput rounds.
#[derive(Debug, Clone)]
struct Throughput {
    lines: usize,
    shape: Shape,
    modules: usize,
    /// Each round's front end plus code generation, with `--jobs 1`.
    one: Vec<Duration>,
    /// The same with the default thread count.
    many: Vec<Duration>,
}

impl Throughput {
    /// Lines per second per core: the lines over the median `--jobs 1`
    /// time.
    fn rate(&self) -> f64 {
        per_second(self.lines, median(&self.one))
    }

    /// The median `--jobs 1` time over the median default-threads time.
    fn speedup(&self) -> f64 {
        quotient(median(&self.one), median(&self.many))
    }

    fn label(&self) -> String {
        format!("{} lines, `{}`", self.lines, self.shape.name())
    }

    fn to_json(&self) -> Value {
        json!({
            "lines": self.lines,
            "shape": self.shape.name(),
            "modules": self.modules,
            "one_thread_ns": self.one.iter().copied().map(nanos).collect::<Vec<_>>(),
            "default_threads_ns": self.many.iter().copied().map(nanos).collect::<Vec<_>>(),
            "lines_per_second_per_core": self.rate().round(),
            "speedup": self.speedup(),
        })
    }
}

/// The ratio's rounds (D-2663).
#[derive(Debug, Clone, Default)]
struct Ratio {
    lines: usize,
    shape: Option<Shape>,
    modules: usize,
    /// `cheby build -o` on a cache that std's debug records fill.
    debug: Vec<Duration>,
    /// `cheby build --release -o` on a cache that std's release records
    /// fill.
    release: Vec<Duration>,
    /// `cheby build -o` on an empty cache.
    debug_empty: Vec<Duration>,
    /// `cheby build --release -o` on an empty cache.
    release_empty: Vec<Duration>,
}

impl Ratio {
    /// The judged ratio: the median release build over the median debug
    /// build, std's records cached.
    fn ratio(&self) -> f64 {
        quotient(median(&self.release), median(&self.debug))
    }

    /// The same on empty caches, reported only.
    fn ratio_empty(&self) -> f64 {
        quotient(median(&self.release_empty), median(&self.debug_empty))
    }

    fn label(&self) -> String {
        format!(
            "{} lines, `{}`",
            self.lines,
            self.shape.map_or("?", Shape::name)
        )
    }

    fn to_json(&self) -> Value {
        let list = |times: &[Duration]| times.iter().copied().map(nanos).collect::<Vec<_>>();
        json!({
            "lines": self.lines,
            "shape": self.shape.map(Shape::name),
            "modules": self.modules,
            "debug_ns": list(&self.debug),
            "release_ns": list(&self.release),
            "debug_empty_ns": list(&self.debug_empty),
            "release_empty_ns": list(&self.release_empty),
            "ratio": self.ratio(),
            "ratio_empty": self.ratio_empty(),
        })
    }
}

/// One budget against its reading.
#[derive(Debug, Clone, PartialEq)]
struct Verdict {
    /// What is read, such as ``Edit to run, `wide`, one body``.
    budget: String,
    /// The decision that sets the number.
    decision: &'static str,
    reading: f64,
    limit: f64,
    /// Whether the reading must stay at or below the limit (or else at or
    /// above it).
    at_most: bool,
    unit: Unit,
}

/// How a reading and its limit print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Seconds,
    LinesPerSecond,
    Ratio,
}

impl Unit {
    fn show(self, value: f64) -> String {
        match self {
            Self::Seconds => format!("{value:.3} s"),
            Self::LinesPerSecond => format!("{:.1}k lines/s", value / 1000.0),
            Self::Ratio => format!("{value:.2}"),
        }
    }
}

impl Verdict {
    fn met(&self) -> bool {
        if self.at_most {
            self.reading <= self.limit
        } else {
            self.reading >= self.limit
        }
    }

    fn to_json(&self, judged: bool) -> Value {
        json!({
            "budget": self.budget,
            "decision": self.decision,
            "reading": self.reading,
            "limit": self.limit,
            "at_most": self.at_most,
            "met": judged.then(|| self.met()),
        })
    }
}

impl Reading {
    /// Every budget the readings taken can judge, in the order of the
    /// table.
    fn verdicts(&self) -> Result<Vec<Verdict>, String> {
        let mut out = Vec::new();
        if let Some(latency) = &self.latency {
            for (shape, limit_ms) in LATENCY_MS {
                for (edit, edit_name) in EDITS {
                    let median = latency
                        .pointer(&format!("/shapes/{shape}/{edit}/median_ns"))
                        .and_then(Value::as_u64)
                        .ok_or_else(|| format!("the latency reading has no {shape} {edit}"))?;
                    out.push(Verdict {
                        budget: format!("Edit to run, `{shape}`, {edit_name}"),
                        decision: "D-1315",
                        reading: Duration::from_nanos(median).as_secs_f64(),
                        limit: Duration::from_millis(limit_ms).as_secs_f64(),
                        at_most: true,
                        unit: Unit::Seconds,
                    });
                }
            }
        }
        for row in self.throughput.iter().flatten() {
            out.push(Verdict {
                budget: format!("Lines per second per core, {}", row.label()),
                decision: "D-1316",
                reading: row.rate(),
                limit: THROUGHPUT_FLOOR,
                at_most: false,
                unit: Unit::LinesPerSecond,
            });
        }
        if let Some(ratio) = &self.ratio {
            out.push(Verdict {
                budget: format!("Release to debug, {}", ratio.label()),
                decision: "D-267",
                reading: ratio.ratio(),
                limit: RATIO_LIMIT,
                at_most: true,
                unit: Unit::Ratio,
            });
        }
        Ok(out)
    }
}

/// The environment variable that marks the optimized re-run, the one
/// `bench-compile` sets.
const RERUN_ENV: &str = "CHEBY_BENCH_RERUN";

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    if cfg!(debug_assertions) && std::env::var_os(RERUN_ENV).is_none() {
        return rerun_optimized(root, args);
    }
    let cheby = match &args.cheby {
        Some(path) => crate::absolute(path)?,
        None => crate::build_cheby(root)?,
    };
    let xtask = std::env::current_exe().map_err(|e| format!("cannot find xtask itself: {e}"))?;
    let base = root.join("target/bench-budgets");
    if base.exists() {
        std::fs::remove_dir_all(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    }
    let rounds = usize::from(args.rounds);
    let judged = rounds == ROUNDS && !args.quick;
    let meta = crate::bench_run::Meta {
        commit: crate::bench_run::head_commit(root),
        cheby: crate::bench_run::relative_to(root, &cheby),
        env: Vec::new(),
        threads: None,
        runs: rounds,
        load_before: crate::bench_run::load_average(),
    };
    let parts: Vec<Part> = Part::ALL
        .into_iter()
        .filter(|part| args.only.is_empty() || args.only.contains(part))
        .collect();
    let mut reading = Reading::default();
    for part in parts {
        match part {
            Part::Ratio => {
                reading.ratio = Some(read_ratio(
                    &cheby,
                    &base,
                    ratio_project(args.quick),
                    rounds,
                )?);
            }
            Part::Throughput => {
                let projects = throughput_projects(args.quick);
                reading.throughput = Some(read_throughput(&xtask, &base, &projects, rounds)?);
            }
            Part::Latency => {
                let cx = crate::bench_oqp11::Cx {
                    cheby: &cheby,
                    env: &[],
                    work: base.join("latency"),
                    lines: latency_lines(args.quick),
                    rounds,
                    from: None,
                };
                reading.latency = Some(crate::bench_oqp11::oqp11(&cx)?);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&base);
    let verdicts = reading.verdicts()?;
    let meta = meta.to_json();
    let table = render(&reading, &verdicts, judged, rounds, &meta);
    print!("{table}");
    if let Some(summary) = &args.summary {
        crate::append(summary, &format!("{table}\n"))?;
    }
    if let Some(out) = &args.json {
        let throughput = reading
            .throughput
            .as_ref()
            .map(|rows| rows.iter().map(Throughput::to_json).collect::<Vec<_>>());
        let value = json!({
            "meta": meta,
            "rounds": rounds,
            "quick": args.quick,
            "judged": judged,
            "verdicts": verdicts.iter().map(|v| v.to_json(judged)).collect::<Vec<_>>(),
            "latency": reading.latency,
            "throughput": throughput,
            "ratio": reading.ratio.as_ref().map(Ratio::to_json),
        });
        let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        std::fs::write(out, format!("{text}\n")).map_err(|e| format!("{}: {e}", out.display()))?;
        eprintln!("bench-budgets: wrote {}", out.display());
    }
    let missed: Vec<&str> = verdicts
        .iter()
        .filter(|v| !v.met())
        .map(|v| v.budget.as_str())
        .collect();
    if judged && !missed.is_empty() {
        return Err(format!(
            "{} of {} budgets missed: {}",
            missed.len(),
            verdicts.len(),
            missed.join("; ")
        ));
    }
    Ok(())
}

/// D-267's ratio (D-2663): per round, a debug and a release `cheby build
/// -o` of the project, each on a fresh cache that the same profile's build
/// of [`crate::bench::std_fill_project`] filled with std's records, then
/// the same two on empty caches.
fn read_ratio(
    cheby: &Path,
    base: &Path,
    (lines, shape): (usize, Shape),
    rounds: usize,
) -> Result<Ratio, String> {
    let dir = base.join(format!("ratio/{}-{lines}", shape.name()));
    let project = cheby_bench_gen::generate(&Config {
        lines,
        shape,
        seed: 1,
    });
    project
        .write(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let fill = crate::bench::std_fill_project(&base.join("ratio"))?;
    let out = base.join("ratio/out");
    let exe = |name: &str| -> Result<String, String> {
        let path = out.join(name);
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{}: not UTF-8", path.display()))
    };
    let (exe, fill_exe) = (exe("bench")?, exe("fill")?);
    let build = |release: bool, std_warm: bool| -> Result<Duration, String> {
        let flags: &[&str] = if release { &["--release"] } else { &[] };
        let cache = crate::cache::fresh("budgets-ratio")?;
        if std_warm {
            let args = [&["build"], flags, &["-o", fill_exe.as_str()]].concat();
            crate::bench::time_on(cheby, &fill, cache.path(), &args, &[], None)?;
        }
        let args = [&["build"], flags, &["-o", exe.as_str()]].concat();
        crate::bench::time_on(cheby, &dir, cache.path(), &args, &[], None)
    };
    let mut ratio = Ratio {
        lines: project.lines(),
        shape: Some(shape),
        modules: project.modules(),
        ..Ratio::default()
    };
    for round in 1..=rounds {
        eprintln!(
            "bench-budgets: ratio, {} lines, `{}`, round {round} of {rounds}",
            ratio.lines,
            shape.name()
        );
        ratio.debug.push(build(false, true)?);
        ratio.release.push(build(true, true)?);
        ratio.debug_empty.push(build(false, false)?);
        ratio.release_empty.push(build(true, false)?);
    }
    let _ = std::fs::remove_dir_all(&out);
    Ok(ratio)
}

/// D-1316's throughput: per round and project, `xtask bench-build` with
/// `--jobs 1` and with the default thread count. Every build of a project
/// must build the same code.
fn read_throughput(
    xtask: &Path,
    base: &Path,
    projects: &[(usize, Shape)],
    rounds: usize,
) -> Result<Vec<Throughput>, String> {
    let mut rows = Vec::with_capacity(projects.len());
    for &(lines, shape) in projects {
        let dir = base.join(format!("throughput/{}-{lines}", shape.name()));
        let project = cheby_bench_gen::generate(&Config {
            lines,
            shape,
            seed: 1,
        });
        project
            .write(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut row = Throughput {
            lines: project.lines(),
            shape,
            modules: project.modules(),
            one: Vec::with_capacity(rounds),
            many: Vec::with_capacity(rounds),
        };
        let mut size = None;
        for round in 1..=rounds {
            eprintln!(
                "bench-budgets: throughput, {} lines, `{}`, round {round} of {rounds}",
                row.lines,
                shape.name()
            );
            for jobs in [Some(1), None] {
                let built = crate::bench::bench_build(xtask, &dir, jobs, &[])?;
                if *size.get_or_insert(built.size) != built.size {
                    return Err(format!(
                        "two builds of {} differ: {:?} and {:?}",
                        row.label(),
                        size,
                        built.size
                    ));
                }
                let time = built.front.saturating_add(built.back);
                if jobs.is_some() {
                    row.one.push(time);
                } else {
                    row.many.push(time);
                }
            }
        }
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        rows.push(row);
    }
    Ok(rows)
}

/// The tables: the verdicts, then each reading's detail.
fn render(
    reading: &Reading,
    verdicts: &[Verdict],
    judged: bool,
    rounds: usize,
    meta: &Value,
) -> String {
    let mut out = String::from(
        "### Compile-speed budgets (D-2483)\n\n\
         | Budget | Decision | Reading | Limit | Verdict |\n\
         | ------ | -------- | ------- | ----- | ------- |\n",
    );
    for v in verdicts {
        let verdict = match (judged, v.met()) {
            (false, _) => "not judged",
            (true, true) => "met",
            (true, false) => "**missed**",
        };
        let bound = if v.at_most { "at most" } else { "at least" };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {bound} {} | {verdict} |",
            v.budget,
            v.decision,
            v.unit.show(v.reading),
            v.unit.show(v.limit),
        );
    }
    let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or("unknown");
    let load = meta
        .get("load")
        .and_then(Value::as_array)
        .and_then(|values| values.first())
        .and_then(Value::as_f64)
        .map_or_else(|| "unknown".to_owned(), |load| format!("{load:.2}"));
    let rounds = if rounds == 1 {
        "1 round".to_owned()
    } else {
        format!("{rounds} rounds")
    };
    let _ = writeln!(
        out,
        "\nEach reading is the median of {rounds}, at commit `{}`, on {} ({} cores, load \
         {load} at the start).",
        text("commit"),
        text("cpu"),
        meta.get("cores").and_then(Value::as_u64).unwrap_or(0),
    );
    if !judged {
        out.push_str(
            "Not a budget reading: the budgets are judged on five rounds of the full projects \
             only (D-2662).\n",
        );
    }
    if let Some(latency) = &reading.latency {
        out.push_str(&render_latency(latency));
    }
    if let Some(rows) = &reading.throughput {
        out.push_str(&render_throughput(rows));
    }
    if let Some(ratio) = &reading.ratio {
        out.push_str(&render_ratio(ratio));
    }
    out
}

/// D-974's rounds: per shape, the cold run and each edit's median.
fn render_latency(latency: &Value) -> String {
    let mut out = String::from(
        "\n| Latency project | Modules | Cold run | One body, median | `main`, median |\n\
         | --------------- | ------- | -------- | ---------------- | -------------- |\n",
    );
    let lines = latency.get("lines").and_then(Value::as_u64).unwrap_or(0);
    let secs = |value: Option<&Value>| {
        value.and_then(Value::as_u64).map_or_else(
            || "-".to_owned(),
            |ns| Unit::Seconds.show(Duration::from_nanos(ns).as_secs_f64()),
        )
    };
    for (shape, _) in LATENCY_MS {
        let Some(row) = latency.pointer(&format!("/shapes/{shape}")) else {
            continue;
        };
        let _ = writeln!(
            out,
            "| {lines} lines, `{shape}` | {} | {} | {} | {} |",
            row.get("modules").and_then(Value::as_u64).unwrap_or(0),
            secs(row.get("cold_ns")),
            secs(row.pointer("/body_edit/median_ns")),
            secs(row.pointer("/main_edit/median_ns")),
        );
    }
    out.push_str(
        "\nLatency (D-974, D-1315): `cheby run` after each edit, on a release `cheby` and a \
         fresh cache per shape; the cold run is reported, never judged.\n",
    );
    out
}

/// D-1316's rows.
fn render_throughput(rows: &[Throughput]) -> String {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n| Throughput project | Modules | 1 thread, median | Lines/s/core | {threads} threads, \
         median | Speedup |"
    );
    out.push_str(
        "| ------------------ | ------- | ---------------- | ------------ | ---------------- | \
         ------- |\n",
    );
    for row in rows {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {:.1}x |",
            row.label(),
            row.modules,
            Unit::Seconds.show(median(&row.one).as_secs_f64()),
            Unit::LinesPerSecond.show(row.rate()),
            Unit::Seconds.show(median(&row.many).as_secs_f64()),
            row.speedup(),
        );
    }
    out.push_str(
        "\nThroughput (D-975, D-1316): `xtask bench-build`, which checks the package and \
         generates code for every function in memory, without the cache. The speedup is \
         reported, never judged (D-644).\n",
    );
    out
}

/// D-267's rounds.
fn render_ratio(ratio: &Ratio) -> String {
    let secs = |times: &[Duration]| Unit::Seconds.show(median(times).as_secs_f64());
    let mut out = String::from(
        "\n| Ratio project | Modules | Cache | Debug build, median | Release build, median | \
         Ratio |\n\
         | ------------- | ------- | ----- | ------------------- | --------------------- | \
         ----- |\n",
    );
    let _ = writeln!(
        out,
        "| {} | {} | std's records | {} | {} | {:.2} |",
        ratio.label(),
        ratio.modules,
        secs(&ratio.debug),
        secs(&ratio.release),
        ratio.ratio(),
    );
    let _ = writeln!(
        out,
        "| {} | {} | empty | {} | {} | {:.2} |",
        ratio.label(),
        ratio.modules,
        secs(&ratio.debug_empty),
        secs(&ratio.release_empty),
        ratio.ratio_empty(),
    );
    out.push_str(
        "\nRatio (D-267, D-2663): `cheby build -o` against `cheby build --release -o`, each on \
         a fresh cache; the row with std's records is judged, and the empty cache, std's first \
         use inside it, is reported.\n",
    );
    out
}

/// The median of `times` (the upper middle of an even count), as D-974's
/// readings take it.
fn median(times: &[Duration]) -> Duration {
    let values: Vec<u64> = times.iter().copied().map(nanos).collect();
    Duration::from_nanos(crate::bench_oqp11::median(&values))
}

fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// `lines` over `time`, per second; 0 for no time.
fn per_second(lines: usize, time: Duration) -> f64 {
    let seconds = time.as_secs_f64();
    if seconds <= 0.0 {
        return 0.0;
    }
    u32::try_from(lines).map_or_else(|_| f64::from(u32::MAX), f64::from) / seconds
}

/// `a` over `b`; 0 when `b` is zero.
fn quotient(a: Duration, b: Duration) -> f64 {
    let b = b.as_secs_f64();
    if b <= 0.0 { 0.0 } else { a.as_secs_f64() / b }
}

/// Runs this command again from an optimized build of xtask, with the same
/// options.
fn rerun_optimized(root: &Path, args: &Args) -> Result<(), String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root)
        .args(["run", "--quiet", "--release", "--package", "xtask", "--"])
        .arg("bench-budgets")
        .args(rerun_args(args)?)
        .env(RERUN_ENV, "1");
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("bench-budgets failed; see the output above".to_owned())
    }
}

/// The options for the optimized re-run: every one given, paths made
/// absolute, since the re-run starts in the repository's root.
fn rerun_args(args: &Args) -> Result<Vec<std::ffi::OsString>, String> {
    let mut out: Vec<std::ffi::OsString> = vec!["--rounds".into(), args.rounds.to_string().into()];
    if let Some(cheby) = &args.cheby {
        out.push("--cheby".into());
        out.push(crate::absolute(cheby)?.into());
    }
    if args.quick {
        out.push("--quick".into());
    }
    if !args.only.is_empty() {
        let names: Vec<&str> = args.only.iter().map(|part| part.name()).collect();
        out.push("--only".into());
        out.push(names.join(",").into());
    }
    if let Some(json) = &args.json {
        out.push("--json".into());
        out.push(crate::absolute(json)?.into());
    }
    if let Some(summary) = &args.summary {
        out.push("--summary".into());
        out.push(crate::absolute(summary)?.into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::Parser as _;

    /// The command line, as `cargo xtask` parses it.
    #[derive(Debug, clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    fn parse(args: &[&str]) -> Result<Args, clap::Error> {
        Cli::try_parse_from(std::iter::once("bench-budgets").chain(args.iter().copied()))
            .map(|cli| cli.args)
    }

    fn ms(values: &[u64]) -> Vec<Duration> {
        values.iter().copied().map(Duration::from_millis).collect()
    }

    fn latency(wide: [u64; 2], deep: [u64; 2]) -> Value {
        let shape = |[body, main]: [u64; 2]| {
            json!({
                "modules": 4001,
                "cold_ns": 1,
                "body_edit": { "median_ns": body.saturating_mul(1_000_000) },
                "main_edit": { "median_ns": main.saturating_mul(1_000_000) },
            })
        };
        json!({
            "lines": 1_000_000,
            "rounds": 5,
            "shapes": { "wide": shape(wide), "deep": shape(deep) },
        })
    }

    fn reading(wide: [u64; 2], rate_ms: u64, release_ms: u64) -> Reading {
        Reading {
            latency: Some(latency(wide, [5_000, 5_000])),
            throughput: Some(vec![Throughput {
                lines: 100_000,
                shape: Shape::Wide,
                modules: 401,
                one: ms(&[
                    rate_ms,
                    rate_ms.saturating_add(1_000),
                    rate_ms.saturating_sub(1_000),
                    rate_ms.saturating_add(2),
                    rate_ms.saturating_sub(2),
                ]),
                many: ms(&[rate_ms / 4; 5]),
            }]),
            ratio: Some(Ratio {
                lines: 100_000,
                shape: Some(Shape::Deep),
                modules: 401,
                debug: ms(&[1_000; 5]),
                release: ms(&[release_ms; 5]),
                debug_empty: ms(&[2_000; 5]),
                release_empty: ms(&[7_000; 5]),
            }),
        }
    }

    /// D-1315's, D-1316's and D-267's numbers, each met at the limit
    /// itself and missed beyond it (D-2662).
    // @decisions: D-267, D-1315, D-1316, D-2483
    #[test]
    fn budgets_are_judged_at_their_numbers() {
        let at_limits = reading([650, 650], 5_000, 3_000).verdicts().unwrap();
        let names: Vec<&str> = at_limits.iter().map(|v| v.budget.as_str()).collect();
        assert_eq!(
            names,
            [
                "Edit to run, `wide`, one body",
                "Edit to run, `wide`, `main`",
                "Edit to run, `deep`, one body",
                "Edit to run, `deep`, `main`",
                "Lines per second per core, 100000 lines, `wide`",
                "Release to debug, 100000 lines, `deep`",
            ]
        );
        assert!(at_limits.iter().all(Verdict::met), "{at_limits:?}");
        let missed = reading([651, 600], 5_001, 3_001).verdicts().unwrap();
        let missed: Vec<&str> = missed
            .iter()
            .filter(|v| !v.met())
            .map(|v| v.decision)
            .collect();
        assert_eq!(missed, ["D-1315", "D-1316", "D-267"]);
    }

    /// A reading is the median of its rounds, not the fastest: one fast
    /// round does not move it.
    #[test]
    fn readings_are_medians() {
        let row = Throughput {
            lines: 100_000,
            shape: Shape::Small,
            modules: 401,
            one: ms(&[9_000, 1_000, 5_000, 5_000, 4_000]),
            many: ms(&[2_000, 2_500, 2_500, 3_000, 2_000]),
        };
        assert!((row.rate() - 20_000.0).abs() < 1e-6, "{}", row.rate());
        assert!((row.speedup() - 2.0).abs() < 1e-9, "{}", row.speedup());
        let ratio = Ratio {
            debug: ms(&[1_000, 1_200, 900, 1_100, 1_000]),
            release: ms(&[2_000, 1_000, 2_000, 9_000, 2_100]),
            ..Ratio::default()
        };
        assert!((ratio.ratio() - 2.0).abs() < 1e-9, "{}", ratio.ratio());
        assert!(ratio.ratio_empty().abs() < f64::EPSILON);
    }

    /// The throughput projects are `bench-compile --shapes 100k,1m`'s
    /// rows, which D-1316's readings came from, and `--quick` swaps every
    /// project for one of 10k lines.
    #[test]
    fn projects_follow_the_decisions() {
        let names = |projects: &[(usize, Shape)]| {
            projects
                .iter()
                .map(|&(lines, shape)| format!("{}-{lines}", shape.name()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&throughput_projects(false)),
            [
                "small-100000",
                "large-100000",
                "wide-100000",
                "large-1000000",
                "wide-1000000"
            ]
        );
        assert!(
            throughput_projects(true)
                .iter()
                .all(|&(lines, _)| lines == QUICK_LINES)
        );
        assert_eq!(ratio_project(false), (100_000, Shape::Deep));
        assert_eq!(ratio_project(true), (QUICK_LINES, Shape::Deep));
        assert_eq!(latency_lines(false), 1_000_000);
    }

    /// Without five rounds of the full projects nothing is judged, and the
    /// table says so.
    #[test]
    fn a_check_of_the_command_judges_nothing() {
        let reading = reading([900, 900], 9_000, 4_000);
        let verdicts = reading.verdicts().unwrap();
        let meta =
            json!({ "commit": "abc1234", "cpu": "a CPU", "cores": 8, "load": [1.5, 1.0, 1.0] });
        let judged = render(&reading, &verdicts, true, 5, &meta);
        assert_eq!(judged.matches("**missed**").count(), 4, "{judged}");
        assert!(
            judged.contains("on a CPU (8 cores, load 1.50 at the start)"),
            "{judged}"
        );
        let unjudged = render(&reading, &verdicts, false, 1, &meta);
        assert!(!unjudged.contains("missed"), "{unjudged}");
        assert_eq!(
            unjudged.matches("not judged").count(),
            verdicts.len(),
            "{unjudged}"
        );
        assert!(unjudged.contains("Not a budget reading"), "{unjudged}");
        assert_eq!(verdicts[0].to_json(false)["met"], Value::Null);
        assert_eq!(verdicts[0].to_json(true)["met"], json!(false));
    }

    /// `--only` takes the readings' names, and the re-run passes every
    /// option on.
    #[test]
    fn options_reach_the_optimized_rerun() {
        let args = parse(&["--only", "ratio,latency", "--rounds", "3", "--quick"]).unwrap();
        assert_eq!(args.only, [Part::Ratio, Part::Latency]);
        let rerun: Vec<String> = rerun_args(&args)
            .unwrap()
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            rerun,
            ["--rounds", "3", "--quick", "--only", "ratio,latency"]
        );
        assert_eq!(parse(&[]).unwrap().rounds, 5);
        assert!(parse(&["--rounds", "0"]).is_err());
        assert!(parse(&["--only", "speed"]).is_err());
    }
}
