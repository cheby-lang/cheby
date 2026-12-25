//! Grants over a build end to end (§13.4, D-2499, D-2509, D-2512, D-2514,
//! D-2736 to D-2740), with what `cheby add`, `cheby update` and
//! `cheby capabilities` print of them (D-2510, D-2511, D-2802 to D-2804): the built binary on real repositories on disk, as in
//! `git_dependencies.rs`. Git's `insteadOf` maps the host
//! `packages.example` to a directory, so no test uses the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::git_fixture;
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TMP: &str = env!("CARGO_TARGET_TMPDIR");
const TIMEOUT: Duration = Duration::from_secs(120);

struct World {
    dir: PathBuf,
    /// A cache of its own, never the one a run shares (D-1556): the tests
    /// change the store in it.
    cache: FreshDir,
}

impl World {
    #[expect(clippy::unwrap_used, reason = "a test helper")]
    fn new(name: &str) -> Self {
        let dir = Path::new(TMP).join("grants").join(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("repos")).unwrap();
        let world = Self {
            dir,
            cache: FreshDir::create("cli-grants").unwrap(),
        };
        world.write(
            "gitconfig",
            &format!(
                "[url \"{}/repos/\"]\n\tinsteadOf = https://packages.example/\n[user]\n\tname = T\n\temail = t@packages.example\n[init]\n\tdefaultBranch = main\n",
                git_fixture::file_url(&world.dir)
            ),
        );
        world
    }

    #[expect(clippy::unwrap_used, reason = "a test helper")]
    fn write(&self, path: &str, text: &str) {
        let path = self.dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn env(&self, cmd: &mut Command) {
        cmd.env("NO_COLOR", "1");
        git_fixture::isolate(cmd, &self.dir.join("gitconfig"));
    }

    #[expect(clippy::unwrap_used, reason = "a test helper")]
    fn git(&self, repo: &str, args: &[&str]) {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(self.dir.join("repos").join(repo));
        self.env(&mut cmd);
        let out = process::run(cmd, None, TIMEOUT).unwrap();
        assert_eq!(out.status, Some(0), "git {args:?}: {}", out.stderr);
    }

    /// Commits the library `repo` at `version`, with `rest` after its
    /// manifest's first lines, and tags it.
    #[expect(clippy::unwrap_used, reason = "a test helper")]
    fn release(&self, repo: &str, version: &str, rest: &str) {
        let dir = self.dir.join("repos").join(repo);
        if !dir.exists() {
            std::fs::create_dir_all(&dir).unwrap();
            self.git(repo, &["init", "--quiet"]);
        }
        self.write(
            &format!("repos/{repo}/cheby.toml"),
            &library(repo, version, rest),
        );
        self.write(&format!("repos/{repo}/src/main.cheby"), &module(repo));
        let tag = format!("v{version}");
        self.git(repo, &["add", "--all"]);
        self.git(repo, &["commit", "--quiet", "--allow-empty", "-m", &tag]);
        self.git(repo, &["tag", "--force", &tag]);
    }

    #[expect(clippy::unwrap_used, reason = "a test helper")]
    fn cheby_in(&self, package: &str, args: &[&str], stdin: Option<&[u8]>) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(self.dir.join(package));
        cmd.env(CACHE_ENV, self.cache.path());
        self.env(&mut cmd);
        if stdin.is_none() {
            cmd.stdin(Stdio::null());
        }
        process::run(cmd, stdin, TIMEOUT).unwrap()
    }

    fn cheby(&self, args: &[&str]) -> RunOutput {
        self.cheby_in("app", args, None)
    }

    fn prints(&self, args: &[&str], stdout: &str, stderr: &str) {
        let out = self.cheby(args);
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str(), out.status),
            (stdout, stderr, Some(0)),
            "{args:?}"
        );
    }

    /// Every command that builds fails with `stderr`, which it prints first.
    fn stops(&self, stderr: &str) {
        for args in [["check"].as_slice(), &["run"], &["test"], &["build"]] {
            // Windows has no executables until M6 (D-935).
            if cfg!(windows) && args == ["build"] {
                continue;
            }
            let out = self.cheby(args);
            assert_eq!(out.status, Some(1), "{args:?}: {}", out.stderr);
            assert!(
                out.stderr.starts_with(stderr),
                "{args:?}:\n{}\nexpected:\n{stderr}",
                out.stderr
            );
        }
    }

    /// The program `app`, whose manifest ends with `rest`.
    fn app(&self, rest: &str) {
        self.write(
            "app/cheby.toml",
            &format!("name = \"app\"\nversion = \"0.1.0\"\ncapabilities = []\n{rest}"),
        );
        self.write(
            "app/src/main.cheby",
            "//! App.\n\nimport std::io\n\nimport client\n\nfn main() {\n  io::println(client::name())\n}\n",
        );
    }
}

fn library(name: &str, version: &str, rest: &str) -> String {
    format!("name = \"{name}\"\nversion = \"{version}\"\nkind = \"library\"\n{rest}")
}

/// A module that names no gated function: a dependency's unused capability
/// is not its user's warning (D-1868), so its declared set is what counts.
fn module(name: &str) -> String {
    format!("//! {name}.\n\n/// The name.\npub fn name() -> String {{\n  \"{name}\"\n}}\n")
}

/// `net` declares `net-connect` at 1.0.0 and adds `env` at 1.1.0, and
/// `client` 0.3.0 and 0.3.1 depend on each, declaring nothing.
fn with_net(name: &str) -> World {
    let world = World::new(name);
    world.release("net", "1.0.0", "capabilities = [\"net-connect\"]\n");
    world.release(
        "net",
        "1.1.0",
        "capabilities = [\"net-connect\", \"env\"]\n",
    );
    for (version, net) in [("0.3.0", "v1.0.0"), ("0.3.1", "v1.1.0")] {
        world.release(
            "client",
            version,
            &format!(
                "capabilities = []\n\n[dependencies]\nnet = {{ git = \"https://packages.example/net\", tag = \"{net}\" }}\n"
            ),
        );
    }
    world
}

/// `[dependencies]` with `client` at `tag`.
fn client_at(tag: &str) -> String {
    format!(
        "\n[dependencies]\nclient = {{ git = \"https://packages.example/client\", tag = \"{tag}\" }}\n"
    )
}

/// `[grants]` with a grant of `names` to `net`.
fn net_grant(names: &str) -> String {
    format!("\n[grants]\n\"https://packages.example/net\" = [{names}]\n")
}

const NET_GRANT: &str = "\n[grants]\n\"https://packages.example/net\" = [\"net-connect\"]\n";

/// A git package that declares a capability stops every command until the
/// root grants it, at the key that brings it in, with the chain and the line
/// to add; a dependency that gains one in an update stops the build again,
/// at the grant, and so does a REPL session (D-2499, D-2514, D-2738,
/// D-2740).
// @decisions: D-2740
#[test]
fn a_dependency_that_gains_a_capability_stops_the_build() {
    let world = with_net("gains");
    world.app(&client_at("v0.3.0"));
    world.prints(
        &["update"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\n",
        "",
    );
    world.stops(
        "error[E0088]: `packages.example/net@1.0.0` declares the capability `net-connect`, which the root package does not grant
 --> cheby.toml:6:1
  |
6 | client = { git = \"https://packages.example/client\", tag = \"v0.3.0\" }
  | ^^^^^^ brings in `packages.example/net@1.0.0`
  |
  = note: the chain that brings it into the build: app -> packages.example/client@0.3.0 -> packages.example/net@1.0.0
  = help: grant it in a new table `[grants]` of `cheby.toml`: `\"https://packages.example/net\" = [\"net-connect\"]`
",
    );
    world.app(&format!("{}{NET_GRANT}", client_at("v0.3.0")));
    world.prints(&["check", "--deny-warnings"], "", "");
    world.prints(&["run"], "client\n", "");
    // An update brings `net` 1.1.0, which adds `env`.
    world.app(&format!("{}{NET_GRANT}", client_at("v0.3.1")));
    let out = world.cheby(&["update"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    world.stops(
        "error[E0088]: `packages.example/net@1.1.0` declares the capability `env`, which the root package does not grant
 --> cheby.toml:9:1
  |
9 | \"https://packages.example/net\" = [\"net-connect\"]
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ leaves out `env`
  |
  = note: the chain that brings it into the build: app -> packages.example/client@0.3.1 -> packages.example/net@1.1.0
  = help: widen the grant in `[grants]`: `\"https://packages.example/net\" = [\"net-connect\", \"env\"]`
",
    );
    let out = world.cheby_in("app", &["repl"], Some(b""));
    assert_ne!(out.status, Some(0), "{}", out.stderr);
    assert!(
        out.stderr.starts_with(
            "error[E0088]: `packages.example/net@1.1.0` declares the capability `env`"
        ),
        "{}",
        out.stderr
    );
    world.app(&format!(
        "{}{}",
        client_at("v0.3.1"),
        net_grant("\"net-connect\", \"env\"")
    ));
    world.prints(&["check", "--deny-warnings"], "", "");
    world.prints(&["run"], "client\n", "");
}

/// A granted name that no package of its URL declares is W0017 at its
/// string, and a grant of a URL that no package of the build has is W0018
/// at its key, in every command, while the build goes on (D-2512, D-2737,
/// D-2739).
#[test]
fn wide_and_unused_grants_warn() {
    let world = with_net("warn");
    world.app(&format!(
        "{}{}\"https://packages.example/old\" = [\"env\"]\n",
        client_at("v0.3.0"),
        net_grant("\"net-connect\", \"process\"")
    ));
    world.prints(
        &["update"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\n",
        "",
    );
    let warnings = "warning[W0017]: grant of `process` to `packages.example/net`, wider than the package's capabilities
 --> cheby.toml:9:50
  |
9 | \"https://packages.example/net\" = [\"net-connect\", \"process\"]
  |                                                  ^^^^^^^^^ `packages.example/net@1.0.0` does not declare it
  |
  = help: remove it from the grant

warning[W0018]: grant for `packages.example/old`, which no package of the build comes from
  --> cheby.toml:10:1
   |
10 | \"https://packages.example/old\" = [\"env\"]
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ not in the build
   |
   = help: remove the grant

";
    world.prints(&["check"], "", warnings);
    world.prints(&["run"], "client\n", warnings);
    let out = world.cheby(&["check", "--deny-warnings"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
}

/// A directory of `[overrides]` takes the grant of the git package it
/// replaces, and declares its own set (D-1860, D-2499).
#[test]
fn an_override_takes_the_grant_of_its_package() {
    let world = with_net("override");
    let overrides = "\n[overrides]\n\"https://packages.example/net\" = { path = \"../net\" }\n";
    world.write(
        "net/cheby.toml",
        &library(
            "net",
            "1.0.5",
            "capabilities = [\"net-connect\", \"file-read\"]\n",
        ),
    );
    world.write("net/src/main.cheby", &module("net"));
    world.app(&format!("{}{overrides}{NET_GRANT}", client_at("v0.3.0")));
    world.prints(
        &["update"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\n",
        "",
    );
    world.stops(
        "error[E0088]: `packages.example/net@1.0.5` declares the capability `file-read`, which the root package does not grant
  --> cheby.toml:12:1
   |
12 | \"https://packages.example/net\" = [\"net-connect\"]
   | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ leaves out `file-read`
   |
   = note: the chain that brings it into the build: app -> packages.example/client@0.3.0 -> packages.example/net@1.0.5
   = note: the directory `../net` of `[overrides]` stands in for it and takes its grant
   = help: widen the grant in `[grants]`: `\"https://packages.example/net\" = [\"net-connect\", \"file-read\"]`
",
    );
    world.app(&format!(
        "{}{overrides}{}",
        client_at("v0.3.0"),
        net_grant("\"net-connect\", \"file-read\"")
    ));
    world.prints(&["run"], "client\n", "");
}

/// A path dependency declares its set and needs no grant, while a git
/// package that it brings in needs one, with the path dependency in the
/// chain (D-2509, D-2738).
// @decisions: D-2509
#[test]
fn path_dependencies_need_no_grant() {
    let world = with_net("path");
    world.write(
        "local/cheby.toml",
        &library("local", "0.2.0", "capabilities = [\"env\"]\n"),
    );
    world.write(
        "local/src/main.cheby",
        &module("local").replace("local", "client"),
    );
    world.app("\n[dependencies]\nclient = { path = \"../local\" }\n");
    world.prints(&["check", "--deny-warnings"], "", "");
    world.prints(&["run"], "client\n", "");
    world.write(
        "local/cheby.toml",
        &library(
            "local",
            "0.2.0",
            "capabilities = [\"env\"]\n\n[dependencies]\nnet = { git = \"https://packages.example/net\", tag = \"v1.0.0\" }\n",
        ),
    );
    world.prints(&["update"], "added packages.example/net@1.0.0\n", "");
    world.stops(
        "error[E0088]: `packages.example/net@1.0.0` declares the capability `net-connect`, which the root package does not grant
 --> cheby.toml:6:1
  |
6 | client = { path = \"../local\" }
  | ^^^^^^ brings in `packages.example/net@1.0.0`
  |
  = note: the chain that brings it into the build: app -> local@0.2.0 -> packages.example/net@1.0.0
  = help: grant it in a new table `[grants]` of `cheby.toml`: `\"https://packages.example/net\" = [\"net-connect\"]`
",
    );
    world.app(&format!(
        "\n[dependencies]\nclient = {{ path = \"../local\" }}\n{NET_GRANT}"
    ));
    world.prints(&["run"], "client\n", "");
}

/// `cheby add` writes a grant of exactly the declared set for each git
/// package it brings into the build for the first time with a set, after
/// the dependency, and prints it; a package that declares nothing gets no
/// grant. A later `cheby add` that moves a granted package to a wider set
/// prints the change and leaves the grant as it is (D-2510, D-2802,
/// D-2803).
// @decisions: D-2510
#[test]
fn add_writes_the_grants_of_new_packages() {
    let world = with_net("add");
    world.app("");
    world.prints(
        &["add", "https://packages.example/client", "--tag", "v0.3.0"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\ngranted \"https://packages.example/net\" = [\"net-connect\"]\n",
        "",
    );
    let manifest = || std::fs::read_to_string(world.dir.join("app/cheby.toml")).unwrap_or_default();
    let granted = format!("{}{NET_GRANT}", client_at("v0.3.0"));
    assert_eq!(
        manifest(),
        format!("name = \"app\"\nversion = \"0.1.0\"\ncapabilities = []\n{granted}")
    );
    world.prints(&["check", "--deny-warnings"], "", "");
    world.prints(&["run"], "client\n", "");
    world.prints(
        &["add", "https://packages.example/client", "--tag", "v0.3.1"],
        "changed packages.example/client@0.3.1 from 0.3.0\nchanged packages.example/net@1.1.0 from 1.0.0\ncapabilities of packages.example/net@1.1.0: added [\"env\"]\n",
        "",
    );
    assert!(manifest().ends_with(NET_GRANT), "{}", manifest());
    let out = world.cheby(&["check"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
}

/// A manifest whose `[grants]` is written inline has no line to add to, so
/// `cheby add` stops and writes nothing, with the line to add (D-2802).
#[test]
fn add_stops_at_inline_grants() {
    let world = with_net("add_inline");
    world.app("grants = {}\n");
    let before = std::fs::read_to_string(world.dir.join("app/cheby.toml")).unwrap_or_default();
    let out = world.cheby(&["add", "https://packages.example/client", "--tag", "v0.3.0"]);
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str(), out.status),
        (
            "",
            "error: cannot add to the `grants` of this `cheby.toml`\nhelp: write `[grants]` as a table of its own, or add the line `\"https://packages.example/net\" = [\"net-connect\"]` yourself\n",
            Some(1)
        )
    );
    assert_eq!(
        std::fs::read_to_string(world.dir.join("app/cheby.toml")).unwrap_or_default(),
        before
    );
    assert!(!world.dir.join("app/cheby.lock").exists());
}

/// `cheby update` prints each package whose set changed, with the names
/// added and removed, and never touches the manifest (D-2510, D-2803).
// @decisions: D-2803
#[test]
fn update_prints_the_sets_that_changed() {
    let world = with_net("update");
    world.app(&format!("{}{NET_GRANT}", client_at("v0.3.0")));
    world.prints(
        &["update"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\n",
        "",
    );
    world.app(&format!("{}{NET_GRANT}", client_at("v0.3.1")));
    world.prints(
        &["update"],
        "changed packages.example/client@0.3.1 from 0.3.0\nchanged packages.example/net@1.1.0 from 1.0.0\ncapabilities of packages.example/net@1.1.0: added [\"env\"]\n",
        "",
    );
    let manifest = std::fs::read_to_string(world.dir.join("app/cheby.toml")).unwrap_or_default();
    assert!(manifest.ends_with(NET_GRANT), "{manifest}");
    world.release("net", "1.2.0", "capabilities = [\"env\", \"file-read\"]\n");
    world.release(
        "client",
        "0.3.2",
        "capabilities = []\n\n[dependencies]\nnet = { git = \"https://packages.example/net\", tag = \"v1.2.0\" }\n",
    );
    world.app(&format!("{}{NET_GRANT}", client_at("v0.3.2")));
    world.prints(
        &["update"],
        "changed packages.example/client@0.3.2 from 0.3.1\nchanged packages.example/net@1.2.0 from 1.1.0\ncapabilities of packages.example/net@1.2.0: added [\"file-read\"], removed [\"net-connect\"]\n",
        "",
    );
    world.prints(&["update"], "", "");
}

/// `cheby capabilities` lists the root, its path dependencies and its git
/// packages with each declared set and, for a git package, how the root's
/// grant covers it, as text and as JSON Lines, from the manifests alone; a
/// grant that does not cover a set is listed, not an error, and a package
/// that is not downloaded is (D-2511, D-2804).
// @decisions: D-2511, D-2804
#[test]
fn capabilities_lists_the_build() {
    let world = with_net("listing");
    world.write(
        "local/cheby.toml",
        &library("local", "0.2.0", "capabilities = [\"env\"]\n"),
    );
    world.write("local/src/main.cheby", &module("local"));
    let deps = |grant: &str| {
        format!(
            "{}local = {{ path = \"../local\" }}\n{grant}",
            client_at("v0.3.0")
        )
    };
    world.app(&deps(""));
    let out = world.cheby(&["capabilities"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    world.prints(
        &["update"],
        "added packages.example/client@0.3.0\nadded packages.example/net@1.0.0\n",
        "",
    );
    let listing = |net: &str| {
        format!(
            "app@0.1.0 (root): []\nlocal@0.2.0 (path): [\"env\"]\npackages.example/client@0.3.0 (git): [], needs no grant\npackages.example/net@1.0.0 (git): [\"net-connect\"], {net}\n"
        )
    };
    world.prints(&["capabilities"], &listing("no grant"), "");
    world.app(&deps(NET_GRANT));
    world.prints(&["capabilities"], &listing("granted"), "");
    world.app(&deps(&net_grant("")));
    world.prints(
        &["capabilities"],
        &listing("the grant leaves out [\"net-connect\"]"),
        "",
    );
    world.app(&deps(&net_grant("\"net-connect\", \"env\"")));
    world.prints(
        &["capabilities"],
        &listing("the grant also has [\"env\"]"),
        "",
    );
    world.prints(
        &["--format", "json", "capabilities"],
        concat!(
            r#"{"type":"package","package":"app@0.1.0","source":"root","capabilities":[]}"#,
            "\n",
            r#"{"type":"package","package":"local@0.2.0","source":"path","capabilities":["env"]}"#,
            "\n",
            r#"{"type":"package","package":"packages.example/client@0.3.0","source":"git","capabilities":[],"url":"packages.example/client","granted":null,"grant":"covers"}"#,
            "\n",
            r#"{"type":"package","package":"packages.example/net@1.0.0","source":"git","capabilities":["net-connect"],"url":"packages.example/net","granted":["net-connect","env"],"grant":"wider","extra":["env"]}"#,
            "\n",
        ),
        "",
    );
}
