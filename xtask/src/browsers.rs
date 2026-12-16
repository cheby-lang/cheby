//! `cargo xtask test-browsers`: the browser smoke test (D-2286). It builds some
//! examples for `js` as a site runs them, and `tests/browser/run.mjs` runs
//! them in headless Chromium, Firefox and `WebKit` through Playwright and
//! compares them with the goldens of `docs/examples/`.
//!
//! Playwright is the one npm package of the repository, locked in
//! `tests/browser/package-lock.json`. It and its browsers are installed by
//! hand:
//!
//! ```sh
//! npm --prefix tests/browser ci
//! npx --prefix tests/browser playwright install --with-deps
//! ```

use std::path::Path;
use std::process::Command;

use cheby_test_support::cache::FreshDir;
use cheby_test_support::example::{self, Example};
use clap::ValueEnum;

/// The examples that run. Each shows something that a browser's engine or its
/// lack of a process could break, and none needs a file, a socket or another
/// program, which a page does not have (D-2274).
const EXAMPLES: [&str; 12] = [
    "001_hello_world",
    // Arguments.
    "002_greet",
    "007_mandelbrot",
    "009_counter_actor",
    // Arguments and standard input.
    "010_guess_number",
    // Fibers and timers.
    "013_dining_philosophers",
    "019_supervisor",
    // Foreign code.
    "020_ffi_handle",
    // Standard error.
    "034_logging",
    // Properties, and the clock of a case.
    "035_inventory_properties",
    // `BigInt`.
    "037_big_numbers",
    "038_job_queue_properties",
];

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Run only in this browser, which may be given more than once; all three without it
    #[arg(long = "browser")]
    browsers: Vec<Browser>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Browser {
    Chromium,
    Firefox,
    Webkit,
}

impl Browser {
    /// The name that Playwright gives it.
    const fn name(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::Webkit => "webkit",
        }
    }
}

/// How an example is built.
#[derive(Clone, Copy)]
enum Form {
    Directory,
    Bundle,
    Minified,
}

impl Form {
    const ALL: [Self; 3] = [Self::Directory, Self::Bundle, Self::Minified];

    const fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Directory => &[],
            Self::Bundle => &["--bundle"],
            Self::Minified => &["--release", "--bundle", "--minify"],
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::Bundle => "bundle",
            Self::Minified => "minified",
        }
    }
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let tests = root.join("tests").join("browser");
    if !tests.join("node_modules").is_dir() {
        return Err(
            "Playwright is not installed: run `npm --prefix tests/browser ci` and `npx --prefix \
             tests/browser playwright install --with-deps`"
                .to_owned(),
        );
    }
    let cheby = crate::build_cheby(root)?;
    let site = FreshDir::create("cheby-browsers")?;
    let examples = example::all(root)?;
    let mut list = Vec::new();
    for (name, form) in EXAMPLES.iter().zip(Form::ALL.iter().cycle()) {
        let example = examples
            .iter()
            .find(|example| example.name == *name)
            .ok_or_else(|| format!("there is no example `{name}`"))?;
        list.push(build(&cheby, example, *form, site.path())?);
    }
    let file = site.path().join("tests.json");
    std::fs::write(&file, serde_json::Value::from(list).to_string())
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let browsers = if args.browsers.is_empty() {
        Browser::value_variants()
    } else {
        &args.browsers
    };
    let status = Command::new("node")
        .arg(tests.join("run.mjs"))
        .arg(site.path())
        .args(browsers.iter().map(|browser| browser.name()))
        .status()
        .map_err(|e| format!("cannot run node: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("the browser smoke test failed".to_owned())
    }
}

/// Builds `example` into the directory `site`, and gives the entry of
/// `tests.json` for it.
fn build(
    cheby: &Path,
    example: &Example,
    form: Form,
    site: &Path,
) -> Result<serde_json::Value, String> {
    let module = match form {
        Form::Directory => format!("{}/program.mjs", example.name),
        Form::Bundle | Form::Minified => format!("{}.mjs", example.name),
    };
    let out = match form {
        Form::Directory => site.join(&example.name),
        Form::Bundle | Form::Minified => site.join(&module),
    };
    let mut cmd = Command::new(cheby);
    cmd.args(["--color=never", "build", "--target", "js"])
        .args(form.flags())
        .arg("-o")
        .arg(&out)
        .current_dir(&example.dir);
    crate::cache::apply(&mut cmd)?;
    let built = cmd
        .output()
        .map_err(|e| format!("cannot run {}: {e}", cheby.display()))?;
    if !built.status.success() {
        return Err(format!(
            "`{}` does not build:\n{}",
            example.name,
            String::from_utf8_lossy(&built.stderr)
        ));
    }
    let goldens = example.goldens()?;
    let env: serde_json::Map<String, serde_json::Value> = goldens
        .env
        .iter()
        .map(|(name, value)| (name.clone(), value.clone().into()))
        .collect();
    Ok(serde_json::json!({
        "name": format!("{} as a {} build", example.name, form.name()),
        "module": module,
        "args": goldens.args,
        "env": env,
        "stdin": goldens.stdin.unwrap_or_default(),
        "stdout": goldens.stdout.unwrap_or_default(),
        "stderr": goldens.stderr.unwrap_or_default(),
        "status": goldens.exit.unwrap_or(0),
    }))
}
