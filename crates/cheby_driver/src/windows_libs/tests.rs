//! Tests `windows_*` of the fetch of Microsoft's libraries (D-3130 to
//! D-3134), against a server on this machine with made-up packages: the
//! real ones are never fetched, and nothing of them is in the repository.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test helpers: a failed setup fails the test"
)]

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use miniz_oxide::deflate::compress_to_vec;

use super::*;
use crate::proofs::sha256_hex;

mod link;

/// A fresh directory, deleted on drop.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("cheby-windows-libs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // macOS keeps its temporary directory behind a link; a resolved path
        // of Windows has a prefix that `lld` does not take.
        Self(if cfg!(windows) {
            dir
        } else {
            dir.canonicalize().unwrap()
        })
    }

    /// The names in the directory `sub`, sorted.
    fn names(&self, sub: &str) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.0.join(sub)) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A server of files by path, which counts what it was asked for.
struct Server {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// Serves `files`; a path that starts with `/moved` redirects to the rest
    /// of it.
    fn new(files: BTreeMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let path = first.split(' ').nth(1).unwrap().to_owned();
                log.lock().unwrap().push(path.clone());
                let (status, extra, body) = if let Some(to) = path.strip_prefix("/moved") {
                    (
                        "302 Found",
                        format!("Location: {to}\r\n"),
                        b"moved".as_slice(),
                    )
                } else if let Some(body) = files.get(&path) {
                    ("200 OK", String::new(), body.as_slice())
                } else {
                    ("404 Not Found", String::new(), b"no".as_slice())
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                    body.len()
                );
                // A client that has seen enough hangs up.
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        Self { url, asked }
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

/// A zip file of `files`, every second one stored and the others deflated.
fn zip_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (n, (path, contents)) in files.iter().enumerate() {
        let (method, packed) = if n % 2 == 1 {
            (0_u16, contents.clone())
        } else {
            (8, compress_to_vec(contents, 6))
        };
        let at = u32::try_from(out.len()).unwrap();
        // Version, flags, method, time, date, checksum, lengths.
        let mut shared = vec![20, 0, 0, 0];
        shared.extend(method.to_le_bytes());
        shared.extend([0; 8]);
        shared.extend(u32::try_from(packed.len()).unwrap().to_le_bytes());
        shared.extend(u32::try_from(contents.len()).unwrap().to_le_bytes());
        shared.extend(u16::try_from(path.len()).unwrap().to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&shared);
        // An extra field that only the local header has.
        out.extend([4, 0]);
        out.extend(path.as_bytes());
        out.extend([1, 0, 0, 0]);
        out.extend(&packed);
        directory.extend(b"PK\x01\x02\x14\x00");
        directory.extend(&shared);
        // Extra field, comment, disk, attributes.
        directory.extend([0; 12]);
        directory.extend(at.to_le_bytes());
        directory.extend(path.as_bytes());
    }
    let count = u16::try_from(files.len()).unwrap().to_le_bytes();
    let at = u32::try_from(out.len()).unwrap().to_le_bytes();
    let len = u32::try_from(directory.len()).unwrap().to_le_bytes();
    out.extend(directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count);
    out.extend(count);
    out.extend(len);
    out.extend(at);
    out.extend(b"\x07\0comment");
    out
}

/// The path of a library in a made-up package, spelled as Microsoft does.
fn path_in(arch: Arch, name: &str) -> String {
    match name {
        "kernel32.lib" => format!("c/um/{}/kernel32.Lib", arch.platform()),
        "advapi32.lib" => format!("c/um/{}/AdvAPI32.Lib", arch.platform()),
        _ => format!("c/lib/{}/{name}", arch.platform()),
    }
}

/// Packages for both platforms, two each, whose libraries hold what
/// `contents` gives: their list, for the server at `url`, and their files.
fn packages(
    contents: impl Fn(Arch, &str) -> Vec<u8>,
) -> (impl Fn(&str) -> List, BTreeMap<String, Vec<u8>>) {
    let mut bodies = BTreeMap::new();
    let mut packages = Vec::new();
    for arch in [Arch::X86_64, Arch::Aarch64] {
        for (n, names) in LIBRARIES.chunks(3).enumerate() {
            let files: Vec<(String, Vec<u8>)> = names
                .iter()
                .map(|name| (path_in(arch, name), contents(arch, name)))
                .collect();
            let mut all = vec![("readme.txt", b"made up".to_vec())];
            all.extend(
                files
                    .iter()
                    .map(|(path, bytes)| (path.as_str(), bytes.clone())),
            );
            let bytes = zip_of(&all);
            let path = format!("/{}-{n}.zip", arch.platform());
            packages.push(Package {
                platform: arch.platform().to_owned(),
                size: u64::try_from(bytes.len()).unwrap(),
                hash: if n == 0 {
                    Hash::Sha256(sha256_hex(&bytes))
                } else {
                    Hash::Sha512(sha512_hex(&bytes))
                },
                url: path.clone(),
                files: names
                    .iter()
                    .zip(&files)
                    .map(|(name, (path, bytes))| LibFile {
                        size: u64::try_from(bytes.len()).unwrap(),
                        name: (*name).to_owned(),
                        path: path.clone(),
                    })
                    .collect(),
            });
            bodies.insert(path, bytes);
        }
    }
    let list = move |url: &str| List {
        terms: vec![
            Terms {
                url: "https://example.com/sdk".to_owned(),
                title: "Made-up SDK".to_owned(),
            },
            Terms {
                url: "https://example.com/tools".to_owned(),
                title: "Made-up Tools".to_owned(),
            },
        ],
        packages: packages
            .iter()
            .cloned()
            .map(|mut package| {
                package.url.insert_str(0, url);
                package
            })
            .collect(),
    };
    (list, bodies)
}

/// Text that differs between libraries and platforms.
fn text(arch: Arch, name: &str) -> Vec<u8> {
    format!("{} of {}\n", name, arch.platform())
        .repeat(100)
        .into_bytes()
}

fn request<'a>(list: &'a List, dir: &'a Path, variable: Option<&str>) -> Request<'a> {
    Request {
        list,
        arch: Arch::X86_64,
        dir,
        variable: variable.map(OsString::from),
        ask: None,
        // Whatever proxy the machine has, the server is on this one.
        options: &["--proto", "=http", "--noproxy", "*"],
    }
}

/// `CHEBY_WINDOWS_LIBS` names a fetched set: it is taken as it is, and a
/// relative path, another platform, a missing record and a missing library
/// are errors that name the variable.
// @decisions: D-3165
#[test]
fn windows_libs_named_by_a_variable() {
    let root = TestDir::new("named");
    let (list, bodies) = packages(text);
    let server = Server::new(bodies);
    let list = list(&server.url);
    let libs = locate(request(&list, &root.0, Some("accept"))).unwrap();
    assert_eq!(named(&list, Arch::X86_64, &root.0).unwrap(), libs);
    let refused = |arch, dir: &Path| {
        let error = named(&list, arch, dir).unwrap_err().to_string();
        assert!(error.contains(LIBS_VAR), "{error}");
    };
    refused(Arch::X86_64, Path::new("target/windows-libs"));
    refused(Arch::Aarch64, &root.0);
    let record = root.0.join(RECORD);
    let accepted = fs::read(&record).unwrap();
    fs::remove_file(&record).unwrap();
    refused(Arch::X86_64, &root.0);
    fs::write(&record, accepted).unwrap();
    assert_eq!(named(&list, Arch::X86_64, &root.0).unwrap(), libs);
    fs::remove_file(libs.dir.join("bcrypt.lib")).unwrap();
    refused(Arch::X86_64, &root.0);
}

/// The variable accepts the terms, the record names them, the libraries are
/// kept in lower case, and the second build needs neither the variable nor
/// the server. Only the platform's own packages are fetched.
// @decisions: D-2479, D-3132, D-3133
#[test]
fn windows_libs_are_fetched_once() {
    let root = TestDir::new("once");
    let (list, bodies) = packages(text);
    let server = Server::new(bodies);
    let list = list(&server.url);
    let libs = locate(request(&list, &root.0, Some("accept"))).unwrap();
    assert_eq!(server.asked(), 3);
    for (path, name) in libs.files().iter().zip(LIBRARIES) {
        assert_eq!(fs::read(path).unwrap(), text(Arch::X86_64, name), "{name}");
    }
    let id = format!("windows-x86_64-{}", list.id("windows-x86_64"));
    assert_eq!(root.names(""), [RECORD, id.as_str()]);
    let mut names: Vec<String> = LIBRARIES.iter().map(|&name| name.to_owned()).collect();
    names.sort();
    assert_eq!(root.names(&id), names);
    assert_eq!(
        fs::read_to_string(root.0.join(RECORD)).unwrap(),
        "Licence terms of Microsoft that were accepted here, through \
         CHEBY_MICROSOFT_LICENSE=accept:\nhttps://example.com/sdk\nhttps://example.com/tools\n"
    );

    assert_eq!(locate(request(&list, &root.0, None)).unwrap(), libs);
    assert_eq!(server.asked(), 3);

    // A file of another length is fetched again, with its set.
    fs::write(libs.dir.join("ntdll.lib"), "short").unwrap();
    locate(request(&list, &root.0, None)).unwrap();
    assert_eq!(server.asked(), 6);
    assert_eq!(
        fs::read(libs.dir.join("ntdll.lib")).unwrap(),
        text(Arch::X86_64, "ntdll.lib")
    );
}

/// Without the acceptance the build is a tool error that names both ways
/// and the terms, and nothing is asked of the server or written.
// @decisions: D-2479, D-3133
#[test]
fn windows_libs_need_the_acceptance() {
    let root = TestDir::new("refused");
    let (list, bodies) = packages(text);
    let server = Server::new(bodies);
    let list = list(&server.url);
    for variable in [None, Some("")] {
        let error = locate(request(&list, &root.0, variable)).unwrap_err();
        assert_eq!(
            error.message(),
            "a build for windows-x86_64 needs libraries of Microsoft, whose licence terms have \
             not been accepted on this machine: run it on a terminal, which asks, or set \
             `CHEBY_MICROSOFT_LICENSE=accept` to accept them. The terms are Microsoft's:\n  \
             Made-up SDK: https://example.com/sdk\n  Made-up Tools: https://example.com/tools"
        );
    }
    for wrong in ["1", "yes", "ACCEPT"] {
        let error = locate(request(&list, &root.0, Some(wrong))).unwrap_err();
        assert!(
            error
                .message()
                .starts_with("CHEBY_MICROSOFT_LICENSE must be `accept`"),
            "{error}"
        );
    }
    let mut no = |_: &str| Ok("y\n".to_owned());
    let error = locate(Request {
        ask: Some(&mut no),
        ..request(&list, &root.0, None)
    })
    .unwrap_err();
    assert!(
        error
            .message()
            .starts_with("Microsoft's licence terms were not accepted"),
        "{error}"
    );
    assert_eq!(server.asked(), 0);
    assert_eq!(root.names(""), Vec::<String>::new());
}

/// The prompt names whose terms they are and links to them. One `yes` is
/// enough for both platforms, and other terms are asked about again.
// @decisions: D-3133
#[test]
fn windows_libs_ask_once() {
    let root = TestDir::new("prompt");
    let (list, bodies) = packages(text);
    let server = Server::new(bodies);
    let mut list = list(&server.url);
    let mut questions = Vec::new();
    let mut yes = |question: &str| {
        questions.push(question.to_owned());
        Ok("Yes\n".to_owned())
    };
    for arch in [Arch::X86_64, Arch::Aarch64, Arch::X86_64] {
        let libs = locate(Request {
            arch,
            ask: Some(&mut yes),
            ..request(&list, &root.0, None)
        })
        .unwrap();
        assert_eq!(
            fs::read(libs.dir.join("libcmt.lib")).unwrap(),
            text(arch, "libcmt.lib")
        );
    }
    assert_eq!(server.asked(), 6);
    if let Some(terms) = list.terms.first_mut() {
        terms.url.push_str("-2");
    }
    locate(Request {
        ask: Some(&mut yes),
        ..request(&list, &root.0, None)
    })
    .unwrap();
    assert_eq!(server.asked(), 6);
    assert_eq!(questions.len(), 2);
    assert_eq!(
        questions[0],
        "A build for windows-x86_64 needs libraries of Microsoft, which `cheby` downloads from \
         Microsoft (1 MB) and keeps in the build cache.\nThey come under Microsoft's licence \
         terms:\n  Made-up SDK: https://example.com/sdk\n  Made-up Tools: \
         https://example.com/tools\nDo you accept these terms? Type `yes` to accept: "
    );
}

/// A package that is not the pinned one is not opened, a redirect is not
/// followed, and a failure leaves nothing but the acceptance.
// @decisions: D-3132
#[test]
fn windows_libs_take_the_pinned_package_only() {
    let root = TestDir::new("wrong");
    let (list, mut bodies) = packages(text);
    let changed = bodies.get_mut("/windows-x86_64-1.zip").unwrap();
    let end = changed.last_mut().unwrap();
    *end = end.wrapping_add(1);
    let server = Server::new(bodies);
    let good = list(&server.url);

    let error = locate(request(&good, &root.0, Some("accept"))).unwrap_err();
    assert!(
        error
            .message()
            .contains("is not the package that this `cheby` pins"),
        "{error}"
    );

    let arm = |list: &List| {
        locate(Request {
            arch: Arch::Aarch64,
            ..request(list, &root.0, None)
        })
    };
    let mut moved = good.clone();
    let mut gone = good.clone();
    let mut lacking = good.clone();
    let mut longer = good.clone();
    for (list, change) in [
        (&mut moved, 0),
        (&mut gone, 1),
        (&mut lacking, 2),
        (&mut longer, 3),
    ] {
        let package = list
            .packages
            .iter_mut()
            .find(|package| package.platform == "windows-aarch64")
            .unwrap();
        match change {
            0 => package.url = package.url.replace("/windows", "/moved/windows"),
            1 => package.url.push_str(".gone"),
            2 => package.files[0].path.push('x'),
            _ => package.files[0].size += 1,
        }
    }
    for (list, message) in [
        (&moved, "cannot download"),
        (&gone, "a newer `cheby` pins another"),
        (&lacking, "it holds no `c/lib/windows-aarch64/libcmt.libx`"),
        (&longer, "bytes, not"),
    ] {
        let error = arm(list).unwrap_err();
        assert!(error.message().contains(message), "{error}");
    }
    assert_eq!(root.names(""), [RECORD]);

    // A list that lacks a library says so before it asks.
    let mut short = good;
    for package in &mut short.packages {
        package.files.retain(|file| file.name != "libcmt.lib");
    }
    let error = locate(request(&short, &root.0.join("new"), None)).unwrap_err();
    assert_eq!(
        error.message(),
        "this `cheby` has no pinned package for Microsoft's `libcmt.lib`, so it cannot link for \
         windows-x86_64"
    );
}

/// Every file of the real list comes from a host of Microsoft, over HTTPS,
/// and is one the link names. The text is what `cargo xtask windows-libs`
/// would write.
// @decisions: D-3130, D-3131, D-3162
#[test]
fn windows_pinned_list_is_well_formed() {
    let list = List::parse(PINNED).unwrap();
    let records: String = PINNED
        .lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect();
    assert_eq!(list.to_text(), records);
    assert!(LIBRARIES.contains(&"bcrypt.lib"));
    assert!(
        list.terms
            .iter()
            .all(|terms| terms.url.starts_with("https://"))
    );
    for package in &list.packages {
        assert!(
            HOSTS.iter().any(|host| package.url.starts_with(host)),
            "{}",
            package.url
        );
        assert!(
            [Arch::X86_64, Arch::Aarch64]
                .iter()
                .any(|arch| arch.platform() == package.platform)
        );
        assert_ne!(package.files, Vec::new());
        for file in &package.files {
            assert!(LIBRARIES.contains(&file.name.as_str()), "{}", file.name);
        }
    }
    for arch in [Arch::X86_64, Arch::Aarch64] {
        for name in LIBRARIES {
            let files = list.of(arch.platform()).flat_map(|package| &package.files);
            let rows = files.filter(|file| file.name == *name).count();
            assert_eq!(rows, 1, "{name} for {}", arch.platform());
        }
    }
    for wrong in [
        "terms https://example.com",
        "file 1 a.lib a.lib",
        "package windows-x86_64 1 sha256:00 https://example.com",
        "other",
    ] {
        assert!(List::parse(wrong).is_err(), "{wrong}");
    }
    let package = format!("package windows-x86_64 1 sha256:{} u\n", "0".repeat(64));
    assert!(List::parse(&format!("{package}file 1 a.lib A b.Lib\n")).is_ok());
    for name in ["A.lib", "../a.lib", "a/b.lib", ".a"] {
        assert!(
            List::parse(&format!("{package}file 1 {name} a\n")).is_err(),
            "{name}"
        );
    }
}

/// A damaged file is an error or other entries, never a panic.
#[test]
fn windows_zip_reader_takes_any_bytes() {
    let files = [
        ("a/one", b"one one one one".to_vec()),
        ("a/two", b"two".to_vec()),
        ("three", Vec::new()),
    ];
    let good = zip_of(&files);
    let read = |bytes: &[u8]| -> Result<Vec<(String, Vec<u8>)>, String> {
        zip::entries(bytes)?
            .iter()
            .map(|entry| Ok((entry.path.clone(), entry.read()?)))
            .collect()
    };
    let expected: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(path, bytes)| ((*path).to_owned(), bytes.clone()))
        .collect();
    assert_eq!(read(&good).unwrap(), expected);
    for len in 0..good.len() {
        let _ = read(&good[..len]);
    }
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut bad = good.clone();
            bad[at] = value;
            let _ = read(&bad);
        }
    }
    assert!(read(b"").is_err());
    assert!(read(&[0; 100]).is_err());
}
