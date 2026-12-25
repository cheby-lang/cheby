//! Tests `packs_*` of the packs of other platforms (D-2476), against a
//! release in a directory of this machine, by a `file:` URL: no test uses
//! the network (D-3193).

use super::*;
use crate::aot::{BuildOptions, BuildOutcome, build_cached};
use crate::cache::{BuildId, CacheLog, Store};

/// A fresh directory with a `release/` and a cache, deleted on drop.
struct Place {
    dir: PathBuf,
}

impl Place {
    fn new(name: &str) -> Self {
        assert!(
            std::env::var_os(cheby_link::archive::PACKS_VAR).is_none(),
            "CHEBY_PACKS would take the held packs' place"
        );
        let dir = std::env::temp_dir().join(format!("cheby-packs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("release")).unwrap();
        Self { dir }
    }

    /// The release's directory as a URL.
    fn url(&self) -> String {
        let path = self.dir.join("release").display().to_string();
        let path = path.replace('\\', "/");
        format!(
            "file://{}{path}",
            if path.starts_with('/') { "" } else { "/" }
        )
    }

    fn cache(&self) -> Cache {
        let store = Store::open(&self.dir.join("cache"), BuildId([7; 16])).unwrap();
        Cache::with_store(store, CacheLog::new(None))
    }

    /// Puts a pack of `platform` with the runtime archive `archive` into
    /// the release, and returns what `cheby` holds of it.
    fn publish(&self, platform: Platform, archive: &[u8]) -> Pack {
        let top = format!("pack-{platform}");
        let staging = self.dir.join("staging");
        fs::create_dir_all(staging.join(&top)).unwrap();
        fs::write(
            staging.join(&top).join(archive_file(platform.is_windows())),
            archive,
        )
        .unwrap();
        fs::write(staging.join(&top).join("LICENSE-MIT"), "MIT\n").unwrap();
        let mut tar = Command::new("tar");
        tar.current_dir(&staging).args(["-czf", "asset", &top]);
        assert!(tar.status().unwrap().success());
        let asset = fs::read(staging.join("asset")).unwrap();
        let pack = Pack {
            platform: platform.name(),
            sum: String::leak(crate::proofs::sha256_hex(&asset)),
            len: u64::try_from(archive.len()).unwrap(),
        };
        fs::write(self.dir.join("release").join(pack.asset()), asset).unwrap();
        pack
    }

    /// The names in the cache's `v1/packs/`, sorted.
    fn kept(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.dir.join("cache/v1/packs")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A platform that the tests do not run on.
fn other() -> Platform {
    if Platform::host() == Some(Platform::LinuxAarch64) {
        Platform::LinuxX86_64
    } else {
        Platform::LinuxAarch64
    }
}

/// Holds `packs` of the release at `place`.
fn hold_at(place: &Place, packs: Vec<Pack>) {
    hold(Packs {
        release: place.url(),
        nightly: false,
        packs: Vec::leak(packs),
    });
}

/// The first use fetches the pack, with its licences, into a directory
/// named by the platform and the sum. After that the release may be gone. A
/// file of another length is fetched again.
// @decisions: D-2476, D-3192
#[test]
fn packs_are_fetched_once() {
    let place = Place::new("once");
    let cache = place.cache();
    let pack = place.publish(other(), b"an archive");
    hold_at(&place, vec![pack]);

    let Archive::ToFetch(found) = find(other(), &cache).unwrap() else {
        panic!("the cache is empty");
    };
    assert_eq!(found.pack, pack);
    assert!(place.kept().is_empty(), "`find` fetches nothing");
    let path = found.fetch(&cache).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"an archive");
    assert_eq!(place.kept(), [pack.dir()]);
    assert!(path.with_file_name("LICENSE-MIT").is_file());

    let asset = place.dir.join("release").join(pack.asset());
    let away = place.dir.join("away");
    fs::rename(&asset, &away).unwrap();
    match find(other(), &cache).unwrap() {
        Archive::Here(kept) => assert_eq!(kept, path),
        Archive::ToFetch(_) => panic!("the pack is in the cache"),
    }

    fs::write(&path, b"an arch").unwrap();
    let Archive::ToFetch(again) = find(other(), &cache).unwrap() else {
        panic!("the file has another length");
    };
    fs::rename(&away, &asset).unwrap();
    again.fetch(&cache).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"an archive");
    assert_eq!(place.kept(), [pack.dir()]);
}

/// An asset with another sum is not opened, and nothing of it stays.
// @decisions: D-2476, D-3192
#[test]
fn packs_with_another_sum_are_refused() {
    let place = Place::new("sum");
    let cache = place.cache();
    let pack = place.publish(other(), b"an archive");
    fs::write(place.dir.join("release").join(pack.asset()), b"other bytes").unwrap();
    hold_at(&place, vec![pack]);
    let Archive::ToFetch(found) = find(other(), &cache).unwrap() else {
        panic!("the cache is empty");
    };
    let error = found.fetch(&cache).unwrap_err();
    assert!(
        error
            .message()
            .contains("does not match the checksum that this `cheby` holds"),
        "{}",
        error.message()
    );
    assert_eq!(place.kept(), [""; 0]);
}

/// A pack that the release lacks is an error that names its URL, and for a
/// nightly `cheby` says what to do.
// @decisions: D-3192
#[test]
fn packs_missing_from_the_release() {
    let place = Place::new("missing");
    let pack = place.publish(other(), b"an archive");
    fs::remove_file(place.dir.join("release").join(pack.asset())).unwrap();
    let mut held = Packs {
        release: place.url(),
        nightly: false,
        packs: Vec::leak(vec![pack]),
    };
    let dir = place.dir.join("cache/v1/packs");
    let stable = fetch(&held, &pack, other(), &dir).unwrap_err();
    assert!(stable.message().contains(&pack.asset()));
    assert!(!stable.message().contains("nightly"));
    held.nightly = true;
    let nightly = fetch(&held, &pack, other(), &dir).unwrap_err();
    assert!(nightly.message().contains("`cheby self update`"));
    assert_eq!(place.kept(), [""; 0]);
}

/// An archive for `platform` that defines the runtime ID's symbol and
/// nothing else: its index alone.
fn made_archive(platform: Platform) -> Vec<u8> {
    let symbol = cheby_runtime::abi::sym::runtime_id_symbol(platform.triple()).unwrap();
    let mut index = 1_u32.to_be_bytes().to_vec();
    index.extend(0_u32.to_be_bytes());
    index.extend(symbol.as_bytes());
    index.push(0);
    if !index.len().is_multiple_of(2) {
        index.push(b'\n');
    }
    let mut bytes = b"!<arch>\n".to_vec();
    let len = index.len();
    bytes.extend(format!("{:<16}{:<12}{:<6}{:<6}{:<8}{len:<10}`\n", "/", 0, 0, 0, 0).bytes());
    bytes.extend(index);
    bytes
}

/// `cheby build --platform` fetches once its program has compiled, and not
/// for one that does not. What it fetched must be a runtime of this
/// `cheby`'s sources. The second build needs no release. The archive has no
/// runtime, so each build ends in its link.
// @decisions: D-2476, D-3192, D-3193
#[test]
fn packs_in_a_build() {
    let place = Place::new("build");
    let pack = place.publish(other(), &made_archive(other()));
    let stale = place.publish(Platform::WindowsAarch64, b"!<arch>\n");
    hold_at(&place, vec![pack, stale]);
    let root = place.dir.join("app");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let build = |source: &str, platform: Platform| {
        fs::write(root.join("src/main.cheby"), source).unwrap();
        let options = BuildOptions {
            platform: Some(platform),
            ..BuildOptions::default()
        };
        let cache = place.cache();
        let outcome = build_cached(&root, &options, &cache);
        cache.finish(false).unwrap();
        outcome
    };
    let good = "fn main() {\n  io::println(\"hi\")\n}\n";
    let good = format!("import std::io\n\n{good}");

    let outcome = build("fn main() {\n  missing()\n}\n", other()).unwrap();
    assert!(matches!(outcome, BuildOutcome::CompileFailed(_)));
    assert!(place.kept().is_empty(), "nothing is fetched for an error");

    let error = build(&good, other()).unwrap_err();
    assert!(error.message().contains("`lld`"), "{}", error.message());
    assert_eq!(place.kept(), [pack.dir()]);

    if Platform::host() != Some(Platform::WindowsAarch64) {
        let error = build(&good, Platform::WindowsAarch64).unwrap_err();
        assert!(error.message().contains("runtime"), "{}", error.message());
    }

    fs::remove_dir_all(place.dir.join("release")).unwrap();
    let error = build(&good, other()).unwrap_err();
    assert!(error.message().contains("`lld`"), "{}", error.message());
}
