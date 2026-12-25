//! The differential of the targets on generated programs: what a program gives
//! on JavaScript is what it gives on `native` (D-232, testing.md §8).
//!
//! `js_differential` generates two kinds of programs from fixed seeds
//! (`cheby_test_support::progen`). Those of `progen::generate` compute with
//! values. Those of `progen::generate_effects` wait, hold channel senders and
//! print which of them are released, call through `dyn` values, dictionaries
//! and closures, and loop by tail calls. Each runs on both targets, as a
//! development build and as a release build, and standard output, standard
//! error and the exit status must be equal. Only a panic of an `Int` that
//! leaves ±(2^53 - 1) may make a run on JS differ, and it ends the comparison
//! there (§12.4).
//!
//! The host is `node`, or the one that `CHEBY_JS_HOST` names. A machine that
//! has no `node` skips the test with a note, as it does the `@js` trials.
//!
//! `CHEBY_JS_DIFF_SEEDS=<from>..<to>` runs these seeds of both kinds instead:
//!
//! ```sh
//! CHEBY_JS_DIFF_SEEDS=1000..1500 cargo xtask test -E 'binary_id(cheby_cli::js_differential)'
//! ```
//!
//! The packages stay under `CARGO_TARGET_TMPDIR/js_differential/`. Run
//! `cheby run` there with and without `--target js` to see a failure again.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cheby_test_support::js::JsHost;
use cheby_test_support::process;
use cheby_test_support::progen::{
    self, DIFF_SEEDS, EFFECT_SEEDS, GenConfig, Program, TargetOptions, TargetReport,
};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// The variable that names other seeds.
const SEEDS_ENV: &str = "CHEBY_JS_DIFF_SEEDS";

/// How many of `rc_differential`'s seeds run here. Their programs hold no
/// handle and never wait, so fewer of them are enough.
const VALUE_PROGRAMS: usize = 20;

#[derive(Debug, Clone, Copy)]
enum Kind {
    Values,
    Effects,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Values => "values",
            Self::Effects => "effects",
        }
    }

    fn program(self, seed: u64) -> Program {
        match self {
            Self::Values => progen::generate(seed, &GenConfig::default()),
            Self::Effects => progen::generate_effects(seed),
        }
    }
}

/// `<from>..<to>`.
fn range(text: &str) -> Option<Range<u64>> {
    let (from, to) = text.split_once("..")?;
    Some(from.trim().parse().ok()?..to.trim().parse().ok()?)
}

/// The programs to run.
fn programs() -> Result<Vec<(Kind, u64)>, String> {
    if let Ok(text) = std::env::var(SEEDS_ENV) {
        let seeds = range(&text).ok_or_else(|| format!("`{SEEDS_ENV}` is `<from>..<to>`"))?;
        return Ok(seeds
            .flat_map(|seed| [(Kind::Values, seed), (Kind::Effects, seed)])
            .collect());
    }
    let values = DIFF_SEEDS.take(VALUE_PROGRAMS).map(|s| (Kind::Values, s));
    Ok(values
        .chain(EFFECT_SEEDS.map(|s| (Kind::Effects, s)))
        .collect())
}

#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn js_differential_native_and_js_agree() {
    let host = match JsHost::from_env().unwrap() {
        Ok(host) => host,
        Err(why) => {
            println!("skipped: {why}");
            return;
        }
    };
    let cache = progen::shared_cache().unwrap();
    let options = TargetOptions {
        host,
        timeout: process::scaled_timeout(Duration::from_secs(120)).unwrap(),
        cache: cache.path().to_path_buf(),
    };
    let programs = programs().unwrap();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(PathBuf, Result<TargetReport, String>)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(&(kind, seed)) = programs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let dir = Path::new(TMP)
                        .join("js_differential")
                        .join(kind.name())
                        .join(seed.to_string());
                    progen::write_package(&kind.program(seed), &dir).unwrap();
                    let outcome = progen::between_targets(Path::new(CHEBY), &dir, &options)
                        .map_err(|e| e.to_string());
                    results.lock().unwrap().push((dir, outcome));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut failures = Vec::new();
    let mut lines = 0usize;
    let mut left_range = 0usize;
    for (dir, outcome) in &results {
        match outcome {
            Ok(report) => {
                lines = lines.saturating_add(report.lines);
                left_range = left_range.saturating_add(report.left_range);
            }
            Err(e) => failures.push(format!("{}: {e}", dir.display())),
        }
    }
    println!(
        "{} programs on native and {}, {lines} lines of output, {left_range} runs left the \
         range of `Int` on JS",
        results.len(),
        host.name()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert_eq!(results.len(), programs.len());
}
