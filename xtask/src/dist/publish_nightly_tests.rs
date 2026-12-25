//! `dist/publish-nightly.sh` against a `gh` that keeps the release in a
//! directory (D-3252, D-3253). The script runs on Linux alone, in the release
//! workflow, and needs GNU's `date`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

/// Stands in for `gh`. The release is `$FAKE/assets/<number>/` for each
/// asset, with its `name`, `label`, `state` and `body`, and the files
/// `tag` and `notes`. Each call adds a line to `$FAKE/calls`. The calls
/// from the `$FAKE_ENDS_AT`th on fail, as those of a job that lost its
/// network do, and that first one does half its work if it uploads. The
/// `$FAKE_FAILS_AT`th call alone fails, after it did its work.
const GH: &str = r#"#!/bin/sh
set -eu
echo "$*" >>"$FAKE/calls"
call=$(wc -l <"$FAKE/calls")
half=
if [ "$call" -ge "${FAKE_ENDS_AT:-1000000}" ]; then
  [ "$call" -eq "$FAKE_ENDS_AT" ] && [ "$1 $2" = "release upload" ] || exit 1
  half=yes
fi
# The line of the file $1, without a process of its own.
get() {
  got=
  [ ! -e "$1" ] || IFS= read -r got <"$1" || :
}
drop() {
  for asset in "$FAKE"/assets/*; do
    get "$asset/name"
    [ "$got" != "$1" ] || rm -r "$asset"
  done
}
case "$*" in
  "release view nightly") [ -d "$FAKE/assets" ] ;;
  "release create nightly "*" --prerelease --target "*" --title Nightly --notes "*)
    mkdir "$FAKE/assets"
    echo created >"$FAKE/created"
    ;;
  "release upload nightly "*" --clobber")
    shift 3
    for file in "$@"; do
      [ "$file" != --clobber ] || continue
      name=${file##*/}
      drop "$name"
      number=$(($(cat "$FAKE/number" 2>/dev/null || echo 100) + 1))
      echo "$number" >"$FAKE/number"
      asset=$FAKE/assets/$number
      mkdir "$asset"
      printf '%s' "$name" >"$asset/name"
      : >"$asset/label"
      if [ -n "$half" ]; then
        printf starter >"$asset/state"
        exit 1
      fi
      printf uploaded >"$asset/state"
      cp "$file" "$asset/body"
    done
    ;;
  "release edit nightly --notes "*) printf '%s' "$5" >"$FAKE/notes" ;;
  "api repos/o/r/releases/tags/nightly --jq "*)
    for asset in "$FAKE"/assets/*; do
      [ -d "$asset" ] || continue
      get "$asset/name"
      line="$asset	$got"
      get "$asset/state"
      line="$line	$got"
      get "$asset/label"
      printf '%s\t%s\n' "$line" "$got"
    done
    ;;
  "api -X DELETE $FAKE/assets/"*) rm -r "$4" ;;
  "api -X PATCH $FAKE/assets/"*" -f name="*)
    name=${6#name=}
    for asset in "$FAKE"/assets/*; do
      # GitHub refuses a second asset of a name.
      get "$asset/name"
      [ "$got" != "$name" ] || exit 1
    done
    printf '%s' "$name" >"$4/name"
    ;;
  "api -X PATCH $FAKE/assets/"*" -f label="*)
    [ "$(cat "$4/state")" = uploaded ]
    printf '%s' "${6#label=}" >"$4/label"
    ;;
  "api -X PATCH repos/o/r/git/refs/tags/nightly -f sha="*" -F force=true")
    printf '%s' "${6#sha=}" >"$FAKE/tag"
    ;;
  *)
    echo "the fake gh does not know: $*" >&2
    exit 1
    ;;
esac
[ "$call" -ne "${FAKE_FAILS_AT:-0}" ]
"#;

/// The files that a nightly replaces, in no order.
const REPLACED: [&str; 6] = [
    "SHA256SUMS",
    "cheby-a.tar.gz",
    "cheby-b.tar.gz",
    "install.ps1",
    "install.sh",
    "version.txt",
];

/// A repository with a release `nightly`, and the nightlies made for it.
struct Repo(PathBuf);

impl Repo {
    /// A repository without a nightly.
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("cheby-publish-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        let gh = root.join("bin/gh");
        fs::write(&gh, GH).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&gh, mode).unwrap();
        Self(root)
    }

    /// A repository whose nightly is `version`, with the packs `packs`.
    fn with(version: &str, packs: &str) -> Self {
        let repo = Self::new();
        fs::create_dir(repo.0.join("assets")).unwrap();
        repo.publishes(version, packs, "2026-01-01");
        repo
    }

    /// Runs the script for the nightly `version`, whose packs have the sum
    /// `packs`, on the day `today`.
    fn publish(&self, version: &str, packs: &str, today: &str, env: &[(&str, String)]) -> Output {
        let files = self.0.join(format!("made-{version}"));
        let _ = fs::remove_dir_all(&files);
        fs::create_dir_all(&files).unwrap();
        for name in REPLACED {
            fs::write(files.join(name), version).unwrap();
        }
        for pack in packs_of(packs) {
            fs::write(files.join(pack), packs).unwrap();
        }
        let _ = fs::remove_file(self.0.join("calls"));
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        Command::new("sh")
            .arg(cheby_test_support::repo_root().join("dist/publish-nightly.sh"))
            .arg(files)
            .args([&format!("commit-{version}"), &format!("notes {version}")])
            .env_clear()
            .env("PATH", path)
            .env("TMPDIR", &self.0)
            .env("FAKE", &self.0)
            .env("GITHUB_REPOSITORY", "o/r")
            .env("NIGHTLY_TODAY", today)
            .env("NIGHTLY_PAUSE", "0")
            .envs(env.iter().map(|(name, value)| (name, value)))
            .output()
            .unwrap()
    }

    /// [`Repo::publish`], which must succeed.
    fn publishes(&self, version: &str, packs: &str, today: &str) {
        let output = self.publish(version, packs, today, &[]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
    }

    /// The whole assets of the release: each name with its label and content.
    fn assets(&self) -> BTreeMap<String, (String, String)> {
        let read = |path: PathBuf| fs::read_to_string(path).unwrap();
        fs::read_dir(self.0.join("assets"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|asset| read(asset.join("state")) == "uploaded")
            .map(|asset| {
                let about = (read(asset.join("label")), read(asset.join("body")));
                (read(asset.join("name")), about)
            })
            .collect()
    }

    /// The names of the packs in the release.
    fn packs(&self) -> Vec<String> {
        let mut names: Vec<String> = self.assets().into_keys().collect();
        names.retain(|name| name.starts_with("pack-"));
        names
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    /// How many calls of `gh` the last run made.
    fn calls(&self) -> usize {
        self.read("calls").lines().count()
    }

    /// Checks that the release is the nightly `version` and nothing else but
    /// packs.
    fn holds(&self, version: &str) {
        let mut assets = self.assets();
        assets.retain(|name, _| !name.starts_with("pack-"));
        let names: Vec<&str> = assets.keys().map(String::as_str).collect();
        assert_eq!(names, REPLACED);
        assert!(assets.values().all(|(_, body)| body == version));
        assert_eq!(self.read("tag"), format!("commit-{version}"));
        assert_eq!(self.read("notes"), format!("notes {version}"));
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The packs with the sum `sum`.
fn packs_of(sum: &str) -> [String; 2] {
    ["a", "b"].map(|platform| format!("pack-{platform}-{sum}.tar.gz"))
}

/// What a release must be at any moment of the change from the nightly 1 to
/// the nightly 2, whose packs are `one` and `two`.
fn check_between(repo: &Repo, at: &str) {
    let assets = repo.assets();
    let is = |name: &str, version: &str| assets.get(name).is_some_and(|(_, body)| body == version);
    let has_packs = |sum: &str| packs_of(sum).iter().all(|pack| assets.contains_key(pack));
    assert!(has_packs("one"), "{at}: the earlier nightly lost its packs");
    if REPLACED.iter().any(|name| is(name, "2")) {
        assert!(has_packs("two"), "{at}: a cheby came before its packs");
    }
    if !REPLACED.iter().all(|name| is(name, "1")) {
        for name in REPLACED {
            let waits = is(&format!("new-{name}"), "2");
            assert!(is(name, "2") || waits, "{at}: {name} is not there yet");
        }
    }
    if !is("SHA256SUMS", "1") {
        let mut others = REPLACED.iter().filter(|name| !name.contains('S'));
        assert!(
            others.all(|name| is(name, "2") || *name == "version.txt"),
            "{at}: SHA256SUMS came before a file it names"
        );
    }
    if !is("version.txt", "1") {
        assert!(is("SHA256SUMS", "2"), "{at}: version.txt came early");
    }
    if repo.read("tag") == "commit-2" {
        assert!(is("version.txt", "2"), "{at}: the tag moved early");
        assert_eq!(repo.read("notes"), "notes 2", "{at}");
    }
}

/// D-3252: wherever the script ends, nobody gets a `cheby` without its packs,
/// the sums and the version come last, and the tag after them; the next run
/// finishes the work.
// @decisions: D-3252
#[test]
fn a_nightly_that_ends_anywhere_is_finished_by_the_next_run() {
    let whole = Repo::with("1", "one");
    whole.publishes("2", "two", "2026-01-02");
    whole.holds("2");
    let calls = whole.calls();
    assert!(calls > 20, "{calls}");
    let packs = whole.packs();
    let end_at = |last: usize| {
        let repo = Repo::with("1", "one");
        let ends = [("FAKE_ENDS_AT", last.to_string())];
        let output = repo.publish("2", "two", "2026-01-02", &ends);
        assert!(!output.status.success(), "it did not end at {last}");
        check_between(&repo, &format!("after {last} of {calls} calls"));
        repo.publishes("2", "two", "2026-01-02");
        repo.holds("2");
        assert_eq!(repo.packs(), packs);
    };
    std::thread::scope(|scope| {
        for first in 1..=4 {
            scope.spawn(move || (first..=calls).step_by(4).for_each(end_at));
        }
    });
}

/// D-3252: a call that fails once while the files change places, although
/// GitHub did what it asked, does not end the script.
// @decisions: D-3252
#[test]
fn a_swap_is_tried_again() {
    let whole = Repo::with("1", "one");
    whole.publishes("2", "two", "2026-01-02");
    let log = whole.read("calls");
    let swaps = log
        .lines()
        .enumerate()
        .filter(|(_, call)| call.starts_with("api -X DELETE") || call.contains(" -f name="));
    let mut tried = 0;
    for (index, call) in swaps {
        let repo = Repo::with("1", "one");
        let fails = [("FAKE_FAILS_AT", (index + 1).to_string())];
        let output = repo.publish("2", "two", "2026-01-02", &fails);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{call}: {errors}");
        repo.holds("2");
        tried += 1;
    }
    assert_eq!(tried, 2 * REPLACED.len());
}

/// D-3253: a pack stays for 30 days after the nightly that replaced it, also
/// when it was the newest for longer, and one that comes back stays on.
// @decisions: D-3253, D-3192
#[test]
fn a_replaced_pack_stays_for_thirty_days() {
    let repo = Repo::with("1", "one");
    let all = |sums: &[&str]| {
        let mut names: Vec<String> = sums.iter().flat_map(|sum| packs_of(sum)).collect();
        names.sort();
        names
    };
    repo.publishes("2", "two", "2026-03-01");
    assert_eq!(repo.packs(), all(&["one", "two"]));
    let label = repo.assets()["pack-a-one.tar.gz"].0.clone();
    assert_eq!(label, "pack-a-one.tar.gz, replaced on 2026-03-01");
    repo.publishes("3", "three", "2026-03-02");
    assert_eq!(repo.packs(), all(&["one", "two", "three"]));
    // The packs of the nightly 2 again: they are not uploaded anew.
    repo.publishes("4", "two", "2026-03-31");
    assert_eq!(repo.packs(), all(&["one", "two", "three"]));
    assert!(!repo.read("calls").contains("upload nightly pack"));
    assert_eq!(repo.assets()["pack-a-two.tar.gz"].0, "");
    // 31 days after the nightly 2.
    repo.publishes("5", "two", "2026-04-01");
    assert_eq!(repo.packs(), all(&["two", "three"]));
    repo.publishes("6", "two", "2026-05-20");
    assert_eq!(repo.packs(), all(&["two"]));
    repo.holds("6");
}

/// The first nightly makes the release.
#[test]
fn the_first_nightly_makes_the_release() {
    let repo = Repo::new();
    repo.publishes("1", "one", "2026-01-01");
    assert_eq!(repo.read("created"), "created\n");
    assert_eq!(repo.calls(), 2);
}

/// The script is where the workflow looks for it.
#[test]
fn the_workflow_runs_the_script() {
    let root = cheby_test_support::repo_root();
    let workflow = Path::new(&root).join(".github/workflows/release.yml");
    let text = fs::read_to_string(workflow).unwrap();
    assert!(text.contains("sh dist/publish-nightly.sh assets \"$SHA\" \"$notes\""));
}
