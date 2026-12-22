//! Tests of the failure file `cheby.failures` (§13.6.1, D-1828,
//! D-1975, D-2003, D-2004) and of the judgement of its entries (D-1829, D-1973, D-1974,
//! D-1989, D-1992, D-1994, D-1995): pure functions over plain data, and
//! [`write()`] in a fresh directory per test.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use cheby_runtime::generic::string_debug_text;

use crate::failures::{
    COMMENT_LINE, Changes, Entry, EntryKind, EntryTarget, FILE_NAME, FailureFile, Header,
    Judgement, ParseError, ReadError, Recorded, RecordedTarget, RunOutcome, SessionResults,
    TestRun, Verdict, WriteError, judge_entries, merge, parse, read, render, write, write_with,
};

/// A fresh directory under the system's temporary directory, removed on
/// drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cheby_driver_failures_{}_{n}_{name}",
            std::process::id()
        ));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn file(&self) -> PathBuf {
        self.0.join(FILE_NAME)
    }

    /// The names in the directory, sorted.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn header(module: &str, name: &str, number: i64) -> Header {
    Header {
        module: module.to_owned(),
        name: name.to_owned(),
        number,
        target: None,
    }
}

fn entry(module: &str, name: &str, number: i64, token: &str, draws: &[&str]) -> Entry {
    Entry::new(header(module, name, number), token.to_owned(), lines(draws))
}

fn lines(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|&text| text.to_owned()).collect()
}

fn parse_err(text: &str) -> ParseError {
    parse(text).unwrap_err()
}

/// The page's example file (§13.6.1).
const EXAMPLE: &str = "\
# Failing cases of property tests. cheby test runs them first.

[my_app \"an index within the list reads Some\" 1]
replay: AQAG77C__a7K5Ar0irHb0pqACgAAAAEA
draw: [0]
draw: 1
";

#[test]
fn failures_parse_the_spec_example_and_render_it_unchanged() {
    let file = parse(EXAMPLE).unwrap();
    assert_eq!(file.leading, lines(&[COMMENT_LINE]));
    assert_eq!(
        file.entries,
        vec![entry(
            "my_app",
            "an index within the list reads Some",
            1,
            "AQAG77C__a7K5Ar0irHb0pqACgAAAAEA",
            &["[0]", "1"],
        )]
    );
    assert_eq!(render(&file), EXAMPLE);
}

#[test]
fn failures_round_trip_names_with_quotes_brackets_and_escapes() {
    let names = [
        "say \"hi\"",
        "a ] bracket]",
        "two\nlines",
        "tab\tand\rreturn",
        "{braces}",
        "back\\slash",
        "bell \u{7} and \u{0} and \u{9f}",
        "é✓ 漢字",
        "",
    ];
    let file = FailureFile {
        leading: Vec::new(),
        entries: names
            .iter()
            .enumerate()
            .map(|(index, &name)| {
                let number = i64::try_from(index.wrapping_add(1)).unwrap();
                entry("app::cart", name, number, "tok", &["\"x\""])
            })
            .collect(),
    };
    let text = render(&file);
    for name in names {
        assert!(
            text.contains(&format!("[app::cart {} ", string_debug_text(name))),
            "{name:?} in {text}"
        );
    }
    let back = parse(&text).unwrap();
    assert_eq!(back.leading, lines(&[COMMENT_LINE]));
    let mut expected = file.entries;
    let mut got = back.entries.clone();
    expected.sort_by_key(|entry| entry.header.number);
    got.sort_by_key(|entry| entry.header.number);
    assert_eq!(got, expected);
    assert_eq!(render(&back), text);
}

#[test]
fn failures_header_renders_the_target_word() {
    let mut js = header("m", "t", 3);
    js.target = Some(EntryTarget::Js);
    assert_eq!(js.render(), "[m \"t\" 3 js]");
    let mut native = header("m", "t", 3);
    native.target = Some(EntryTarget::Native);
    assert_eq!(native.render(), "[m \"t\" 3 native]");
    assert_eq!(header("m", "a \"b\"", 12).render(), r#"[m "a \"b\"" 12]"#);
}

#[test]
fn failures_sort_by_path_name_number_target_and_token() {
    let mut js = entry("m", "t", 2, "a", &[]);
    js.header.target = Some(EntryTarget::Js);
    let mut native = entry("m", "t", 2, "a", &[]);
    native.header.target = Some(EntryTarget::Native);
    let file = FailureFile {
        leading: Vec::new(),
        entries: vec![
            entry("m", "t", 10, "a", &[]),
            native,
            entry("m", "u", 1, "a", &[]),
            entry("m", "t", 2, "b", &[]),
            js,
            entry("m", "t", 2, "a", &[]),
            entry("m_x", "t", 1, "a", &[]),
            entry("m::x", "t", 1, "a", &[]),
            entry("m", "T", 1, "a", &[]),
        ],
    };
    let text = render(&file);
    let headers: Vec<String> = text
        .lines()
        .filter(|line| line.starts_with('['))
        .map(str::to_owned)
        .collect();
    // ':' (0x3a) sorts before '_' (0x5f), 'T' before 't', 2 before 10,
    // none before js before native, then the token.
    assert_eq!(
        headers,
        lines(&[
            "[m \"T\" 1]",
            "[m \"t\" 2]",
            "[m \"t\" 2]",
            "[m \"t\" 2 js]",
            "[m \"t\" 2 native]",
            "[m \"t\" 10]",
            "[m \"u\" 1]",
            "[m::x \"t\" 1]",
            "[m_x \"t\" 1]",
        ])
    );
    let a = text.find("[m \"t\" 2]\nreplay: a").unwrap();
    let b = text.find("[m \"t\" 2]\nreplay: b").unwrap();
    assert!(a < b);
}

#[test]
fn failures_sort_names_by_their_debug_text() {
    // As debug text "{" is `"\{"`, whose backslash (0x5c) sorts before
    // 'a' (0x61), though '{' itself (0x7b) sorts after it.
    let file = FailureFile {
        leading: Vec::new(),
        entries: vec![entry("m", "a", 1, "t", &[]), entry("m", "{", 1, "t", &[])],
    };
    let text = render(&file);
    assert!(text.find(r#"[m "\{" 1]"#).unwrap() < text.find(r#"[m "a" 1]"#).unwrap());
}

/// CRLF line ends and blank lines are two of the reader's allowances (D-2003).
// @decisions: D-2003
#[test]
fn failures_read_crlf_line_ends_and_ignore_blank_lines() {
    let text = "# head\r\n\r\n\r\n[m \"t\" 1]\r\nreplay: X\r\ndraw: 1\r\n\r\n  \r\n[m \"t\" 2 js]\r\nreplay: Y\r\n";
    let file = parse(text).unwrap();
    assert_eq!(file.leading, lines(&["# head"]));
    let mut second = entry("m", "t", 2, "Y", &[]);
    second.header.target = Some(EntryTarget::Js);
    assert_eq!(file.entries, vec![entry("m", "t", 1, "X", &["1"]), second]);
    assert!(!render(&file).contains('\r'));
}

/// Each parse error is `cheby.failures:<line>: <message>`, with the messages
/// D-2003 lists.
#[test]
fn failures_parse_errors_name_their_line() {
    let cases: [(&str, usize, &str); 14] = [
        (
            "[m \"t\" 1]\ndraw: 1\nreplay: X\n",
            2,
            "a `draw:` line before the `replay:` line",
        ),
        (
            "[m \"t\" 1]\nreplay: X\nreplay: Y\n",
            3,
            "a second `replay:` line in one entry",
        ),
        (
            "# c\n\n[m \"t\" 0]\nreplay: X\n",
            3,
            "property number 0: properties are numbered from 1",
        ),
        (
            "[m \"t\" 1 wasm]\nreplay: X\n",
            1,
            "unknown target `wasm`: expected `native` or `js`",
        ),
        (
            "[m \"t\" 1]\nreplay: X\n\n[m \"t\" 2]\n\n[m \"t\" 3]\nreplay: Z\n",
            4,
            "the entry has no `replay:` line",
        ),
        ("\n[m \"t\" 1]\n", 2, "the entry has no `replay:` line"),
        ("replay: X\n", 1, "a `replay:` line outside an entry"),
        ("# c\ndraw: 1\n", 2, "a `draw:` line outside an entry"),
        ("hello\n", 1, "a line outside an entry"),
        (
            "[m \"t\" 1]\nreplay: X\nhello\n",
            3,
            "expected a `replay:` or `draw:` line",
        ),
        (
            "[m \"t\" x]\nreplay: X\n",
            1,
            "the property number `x` is not a whole number",
        ),
        (
            "[m \"t\" 99999999999999999999]\nreplay: X\n",
            1,
            "the property number `99999999999999999999` is too large",
        ),
        (
            "[m \"t\\q\" 1]\nreplay: X\n",
            1,
            "the test name is not a string's debug text",
        ),
        (
            "[m t 1]\nreplay: X\n",
            1,
            "the test name is not a string's debug text",
        ),
    ];
    for (text, line, message) in cases {
        let error = parse_err(text);
        assert_eq!(
            (error.line, error.message.as_str()),
            (line, message),
            "{text:?}"
        );
        assert_eq!(
            error.to_string(),
            format!("cheby.failures:{line}: {message}")
        );
    }
}

/// The reader accepts the written form with its three allowances and nothing
/// else (D-2003).
#[test]
fn failures_parse_only_the_written_form() {
    let cases: [(&str, usize, &str); 18] = [
        ("\u{feff}# c\n", 1, "the file starts with a byte order mark"),
        (
            "[m \"t\" 01]\nreplay: X\n",
            1,
            "the property number `01` starts with 0",
        ),
        ("[m \"t\" 1]\nreplay:X\n", 2, "expected `replay: <token>`"),
        ("[m \"t\" 1]\nreplay:\n", 2, "expected `replay: <token>`"),
        ("[m \"t\" 1]\nreplay: \n", 2, "expected `replay: <token>`"),
        ("[m \"t\" 1]\nreplay:  X\n", 2, "expected `replay: <token>`"),
        (
            "[m \"t\" 1]\nreplay: X\ndraw:1\n",
            3,
            "expected `draw: <debug text>`",
        ),
        (
            "[m \"t\" 1]\nreplay: X\ndraw: \n",
            3,
            "expected `draw: <debug text>`",
        ),
        ("  # c\n", 1, "the line starts with a space or a tab"),
        (
            "[m \"t\" 1]\nreplay: X\n\tdraw: 1\n",
            3,
            "the line starts with a space or a tab",
        ),
        (
            " [m \"t\" 1]\nreplay: X\n",
            1,
            "the line starts with a space or a tab",
        ),
        ("[My \"t\" 1]\nreplay: X\n", 1, "`My` is not a module path"),
        (
            "[a::::b \"t\" 1]\nreplay: X\n",
            1,
            "`a::::b` is not a module path",
        ),
        (
            "[a::1b \"t\" 1]\nreplay: X\n",
            1,
            "`a::1b` is not a module path",
        ),
        ("[_ \"t\" 1]\nreplay: X\n", 1, "`_` is not a module path"),
        (
            "[m \"bell\u{7}\" 1]\nreplay: X\n",
            1,
            "the test name is not a string's debug text",
        ),
        (
            "[m \"\\u{41}\" 1]\nreplay: X\n",
            1,
            "the test name is not a string's debug text",
        ),
        (
            "[m \"{x}\" 1]\nreplay: X\n",
            1,
            "the test name is not a string's debug text",
        ),
    ];
    for (text, line, message) in cases {
        let error = parse_err(text);
        assert_eq!(
            (error.line, error.message.as_str()),
            (line, message),
            "{text:?}"
        );
    }
    // Spaces and tabs at the end of a line are dropped.
    let file = parse("[_m::a_1 \"t\" 1]  \nreplay: X\t\ndraw: 1 \n").unwrap();
    assert_eq!(file.entries, vec![entry("_m::a_1", "t", 1, "X", &["1"])]);
}

/// A header that differs from its written form does not parse, with the
/// messages of D-2003.
#[test]
fn failures_reject_malformed_headers() {
    for text in [
        "[m \"t\" 1\nreplay: X\n",
        "[m]\nreplay: X\n",
        "[ \"t\" 1]\nreplay: X\n",
        "[m \"t\"]\nreplay: X\n",
        "[m \"t\"1]\nreplay: X\n",
        "[m \"t\" ]\nreplay: X\n",
    ] {
        let error = parse_err(text);
        assert_eq!(error.line, 1, "{text:?}");
    }
    assert_eq!(
        parse_err("[m]\nreplay: X\n").message,
        "expected a header `[<module path> \"<test name>\" <property number>]`"
    );
    for escape in [r"\u{}", r"\u{1234567}", r"\u{d800}", r"\u12", r"\u{zz}"] {
        let text = format!("[m \"a{escape}\" 1]\nreplay: X\n");
        assert_eq!(
            parse_err(&text).message,
            "the test name is not a string's debug text",
            "{escape}"
        );
    }
}

/// A byte that is not UTF-8 is `the line is not UTF-8 text` on its line
/// (D-2003).
#[test]
fn failures_read_reports_a_byte_that_is_not_utf8() {
    let dir = TempDir::new("utf8");
    std::fs::write(dir.file(), b"# ok\n\n[m \"t\" 1]\nreplay: \xff\n").unwrap();
    let Err(ReadError::Parse(error)) = read(dir.path()) else {
        panic!("expected a parse error");
    };
    assert_eq!(
        error.to_string(),
        "cheby.failures:4: the line is not UTF-8 text"
    );
}

#[test]
fn failures_read_gives_none_without_a_file() {
    let dir = TempDir::new("absent");
    assert!(read(dir.path()).unwrap().is_none());
    std::fs::write(dir.file(), EXAMPLE).unwrap();
    assert_eq!(read(dir.path()).unwrap().unwrap().entries.len(), 1);
}

/// A rewrite keeps the leading block at the start and moves the comments
/// directly above an entry with it (D-1975, D-2003).
#[test]
fn failures_keep_the_leading_block_and_comments_above_an_entry() {
    let text = "\
# My notes about this file.
# Second line.

# Another paragraph.

# about z
[m \"z\" 1]
replay: Z
# dropped: inside an entry
draw: 1
# about a, moves with it
[m \"a\" 1]
replay: A

# dropped: followed by a blank line

[m \"b\" 1]
replay: B
# dropped: at the end
";
    let file = parse(text).unwrap();
    assert_eq!(
        file.leading,
        lines(&[
            "# My notes about this file.",
            "# Second line.",
            "",
            "# Another paragraph.",
        ])
    );
    assert_eq!(
        render(&file),
        "\
# My notes about this file.
# Second line.

# Another paragraph.

# about a, moves with it
[m \"a\" 1]
replay: A

[m \"b\" 1]
replay: B

# about z
[m \"z\" 1]
replay: Z
draw: 1
"
    );
}

/// A comment run that starts the file is its leading block, also directly
/// above the first header (D-2003).
#[test]
fn failures_comments_that_start_the_file_are_its_leading_block() {
    let file = parse("# head\n[m \"t\" 1]\nreplay: X\n").unwrap();
    assert_eq!(file.leading, lines(&["# head"]));
    assert_eq!(file.entries.first().unwrap().comments, Vec::<String>::new());
    assert_eq!(render(&file), "# head\n\n[m \"t\" 1]\nreplay: X\n");
}

/// A file without leading comments gets the comment line (D-2021).
// @decisions: D-2021
#[test]
fn failures_without_leading_comments_get_the_comment_line() {
    let file = parse("[m \"t\" 1]\nreplay: X\n").unwrap();
    assert_eq!(file.leading, Vec::<String>::new());
    assert_eq!(
        render(&file),
        format!("{COMMENT_LINE}\n\n[m \"t\" 1]\nreplay: X\n")
    );
    assert_eq!(render(&parse("").unwrap()), format!("{COMMENT_LINE}\n"));
}

#[test]
fn failures_duplicate_entries_merge_silently() {
    let text = "\
[m \"t\" 1]
replay: X

# second copy
[m \"t\" 1]
replay: X
draw: 7

[m \"t\" 1 js]
replay: X
";
    let file = parse(text).unwrap();
    let mut merged = entry("m", "t", 1, "X", &["7"]);
    merged.comments = lines(&["# second copy"]);
    let mut js = entry("m", "t", 1, "X", &[]);
    js.header.target = Some(EntryTarget::Js);
    assert_eq!(file.entries, vec![merged, js]);
}

#[test]
fn failures_merge_fills_replaces_adds_removes_and_dedupes() {
    let mut kept = entry("m", "t", 1, "OLD", &["[5]"]);
    kept.comments = lines(&["# why this matters"]);
    let on_disk = FailureFile {
        leading: lines(&["# head"]),
        entries: vec![
            kept.clone(),
            entry("m", "t", 2, "BARE", &[]),
            entry("m", "u", 1, "GONE", &["1"]),
        ],
    };
    let changes = Changes {
        fills: vec![(entry("m", "t", 2, "BARE", &[]).key(), lines(&["3"]))],
        replacements: vec![(kept.key(), entry("m", "t", 1, "NEW", &["[0]"]))],
        additions: vec![
            entry("m", "v", 1, "ADD", &["0"]),
            entry("m", "v", 1, "ADD", &["0"]),
        ],
        removals: vec![entry("m", "u", 1, "GONE", &["1"]).key()],
    };
    assert!(!changes.is_empty());
    let merged = merge(on_disk, &changes);
    let mut replaced = entry("m", "t", 1, "NEW", &["[0]"]);
    replaced.comments = lines(&["# why this matters"]);
    assert_eq!(
        merged,
        FailureFile {
            leading: lines(&["# head"]),
            entries: vec![
                replaced,
                entry("m", "t", 2, "BARE", &["3"]),
                entry("m", "v", 1, "ADD", &["0"]),
            ],
        }
    );
}

#[test]
fn failures_merge_adds_a_replacement_whose_entry_is_gone() {
    let changes = Changes {
        replacements: vec![(
            entry("m", "t", 1, "OLD", &[]).key(),
            entry("m", "t", 1, "NEW", &["1"]),
        )],
        fills: vec![(entry("m", "t", 9, "GONE", &[]).key(), lines(&["1"]))],
        removals: vec![entry("m", "t", 8, "GONE", &[]).key()],
        ..Changes::default()
    };
    let merged = merge(FailureFile::default(), &changes);
    assert_eq!(merged.entries, vec![entry("m", "t", 1, "NEW", &["1"])]);
}

#[test]
fn failures_merge_never_overwrites_existing_draw_lines_by_a_fill() {
    let on_disk = FailureFile {
        leading: Vec::new(),
        entries: vec![entry("m", "t", 1, "X", &["1"])],
    };
    let changes = Changes {
        fills: vec![(entry("m", "t", 1, "X", &[]).key(), lines(&["2"]))],
        ..Changes::default()
    };
    assert_eq!(merge(on_disk.clone(), &changes), on_disk);
    assert!(Changes::default().is_empty());
}

#[test]
fn failures_write_creates_no_file_when_nothing_is_added() {
    let dir = TempDir::new("no_create");
    let changes = Changes {
        removals: vec![entry("m", "t", 1, "X", &[]).key()],
        fills: vec![(entry("m", "t", 1, "X", &[]).key(), lines(&["1"]))],
        ..Changes::default()
    };
    assert!(!write(dir.path(), &changes).unwrap());
    assert_eq!(dir.names(), Vec::<String>::new());
}

#[test]
fn failures_write_rewrites_no_file_that_does_not_change() {
    let dir = TempDir::new("unchanged");
    // Not in the writer's form: unsorted, CRLF, a stray comment.
    let text = "[m \"z\" 1]\r\nreplay: Z\r\n# stray\r\ndraw: 1\r\n[m \"a\" 1]\r\nreplay: A\r\n";
    std::fs::write(dir.file(), text).unwrap();
    let changes = Changes {
        additions: vec![entry("m", "a", 1, "A", &[])],
        removals: vec![entry("m", "q", 1, "NONE", &[]).key()],
        ..Changes::default()
    };
    assert!(!write(dir.path(), &changes).unwrap());
    assert_eq!(std::fs::read_to_string(dir.file()).unwrap(), text);
}

#[test]
fn failures_write_merges_with_the_file_on_disk_and_leaves_no_temp_file() {
    let dir = TempDir::new("merge");
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &["[1]"])],
        ..Changes::default()
    };
    assert!(write(dir.path(), &changes).unwrap());
    assert_eq!(dir.names(), lines(&[FILE_NAME]));
    // Another run added an entry meanwhile; this run's write keeps it.
    let mut text = std::fs::read_to_string(dir.file()).unwrap();
    text.push_str("\n# by hand\n[m \"a\" 1]\nreplay: HAND\n");
    std::fs::write(dir.file(), &text).unwrap();
    let changes = Changes {
        fills: vec![(entry("m", "a", 1, "HAND", &[]).key(), lines(&["0"]))],
        ..Changes::default()
    };
    assert!(write(dir.path(), &changes).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.file()).unwrap(),
        format!(
            "{COMMENT_LINE}\n\n# by hand\n[m \"a\" 1]\nreplay: HAND\ndraw: 0\n\n[m \"t\" 1]\nreplay: X\ndraw: [1]\n"
        )
    );
    assert_eq!(dir.names(), lines(&[FILE_NAME]));
}

#[test]
fn failures_pruning_the_last_entry_leaves_the_leading_comments() {
    let dir = TempDir::new("prune_last");
    std::fs::write(dir.file(), EXAMPLE).unwrap();
    let file = read(dir.path()).unwrap().unwrap();
    let judgement = judge_entries(&file, &[EntryKind::Orphan], &[], true);
    assert_eq!(judgement.stale, vec![0]);
    assert!(write(dir.path(), &judgement.changes).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.file()).unwrap(),
        format!("{COMMENT_LINE}\n")
    );
}

#[test]
fn failures_a_failed_rename_leaves_no_temp_file() {
    let dir = TempDir::new("rename");
    std::fs::write(dir.file(), EXAMPLE).unwrap();
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &[])],
        ..Changes::default()
    };
    let result = write_with(dir.path(), &changes, |from, _| {
        assert!(from.exists());
        Err(io::Error::other("rename refused"))
    });
    let Err(WriteError::Write(error)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(error.to_string(), "rename refused");
    assert_eq!(dir.names(), lines(&[FILE_NAME]));
    assert_eq!(std::fs::read_to_string(dir.file()).unwrap(), EXAMPLE);
}

#[test]
fn failures_a_re_read_that_does_not_parse_writes_nothing() {
    let dir = TempDir::new("reread");
    std::fs::write(dir.file(), "[m \"t\" 0]\nreplay: X\n").unwrap();
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &[])],
        ..Changes::default()
    };
    let result = write(dir.path(), &changes);
    let Err(WriteError::Reread(ReadError::Parse(error))) = result else {
        panic!("{result:?}");
    };
    assert_eq!(
        error,
        ParseError {
            line: 1,
            message: "property number 0: properties are numbered from 1".to_owned(),
        }
    );
    assert_eq!(dir.names(), lines(&[FILE_NAME]));
}

#[cfg(unix)]
#[test]
fn failures_a_write_that_fails_is_an_error() {
    // A directory where the temporary file goes makes its write fail,
    // whoever runs the test.
    let dir = TempDir::new("write_fails");
    std::fs::write(dir.file(), EXAMPLE).unwrap();
    let temp = format!("{FILE_NAME}.tmp-{}", std::process::id());
    std::fs::create_dir(dir.path().join(&temp)).unwrap();
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &[])],
        ..Changes::default()
    };
    let result = write(dir.path(), &changes);
    assert!(matches!(result, Err(WriteError::Write(_))), "{result:?}");
    assert_eq!(dir.names(), lines(&[FILE_NAME, &temp]));
    assert_eq!(std::fs::read_to_string(dir.file()).unwrap(), EXAMPLE);
}

#[cfg(unix)]
#[test]
fn failures_a_write_into_a_read_only_directory_is_an_error() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new("read_only");
    std::fs::write(dir.file(), EXAMPLE).unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root writes into a read-only directory anyway: then there is
    // nothing to check.
    let probe = dir.path().join("probe");
    let writable = std::fs::write(&probe, "").is_ok();
    let _ = std::fs::remove_file(&probe);
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &[])],
        ..Changes::default()
    };
    let result = write(dir.path(), &changes);
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    if !writable {
        assert!(matches!(result, Err(WriteError::Write(_))), "{result:?}");
        assert_eq!(dir.names(), lines(&[FILE_NAME]));
        assert_eq!(std::fs::read_to_string(dir.file()).unwrap(), EXAMPLE);
    }
}

/// A `cheby.failures` that exists and cannot be read, here a directory, is an
/// I/O error, which `cheby test` reports as `cannot read cheby.failures:
/// <error>` (D-2004).
// @decisions: D-2004
#[test]
fn failures_a_file_that_cannot_be_read_is_an_io_error() {
    // `cheby.failures` is a directory.
    let dir = TempDir::new("unreadable");
    std::fs::create_dir(dir.file()).unwrap();
    assert!(matches!(read(dir.path()), Err(ReadError::Io(_))));
    let changes = Changes {
        additions: vec![entry("m", "t", 1, "X", &[])],
        ..Changes::default()
    };
    let result = write(dir.path(), &changes);
    assert!(
        matches!(result, Err(WriteError::Reread(ReadError::Io(_)))),
        "{result:?}"
    );
    assert_eq!(dir.names(), lines(&[FILE_NAME]));
}

/// A leading block of the file's own takes the comment line's place, also
/// when the last entry is pruned (D-2021).
#[test]
fn failures_pruning_the_last_entry_keeps_a_leading_block_of_its_own() {
    let dir = TempDir::new("prune_last_custom");
    let text = "# Our cases.\n\n# Second paragraph.\n\n[m \"t\" 1]\nreplay: X\n";
    std::fs::write(dir.file(), text).unwrap();
    let file = read(dir.path()).unwrap().unwrap();
    let judgement = judge_entries(&file, &[EntryKind::Orphan], &[], true);
    assert!(write(dir.path(), &judgement.changes).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.file()).unwrap(),
        "# Our cases.\n\n# Second paragraph.\n"
    );
}

// judge_entries

/// A file of the given entries.
fn file_of(entries: Vec<Entry>) -> FailureFile {
    FailureFile {
        leading: Vec::new(),
        entries,
    }
}

/// A test `m "t"` with its outcome and results.
fn run(outcome: RunOutcome, results: SessionResults) -> TestRun {
    TestRun {
        module: "m".to_owned(),
        name: "t".to_owned(),
        outcome,
        results: Some(results),
    }
}

fn results(
    started: i64,
    verdicts: Vec<(usize, Verdict, Vec<String>)>,
    recorded: Vec<Recorded>,
) -> SessionResults {
    SessionResults {
        started,
        verdicts,
        recorded,
    }
}

fn recorded(property: i64, token: &str, draws: &[&str], replaces: Option<usize>) -> Recorded {
    Recorded {
        property,
        token: token.to_owned(),
        draws: lines(draws),
        replaces,
        target: None,
    }
}

#[test]
fn judge_failures_an_orphan_is_stale_and_pruned() {
    let file = file_of(vec![entry("m", "gone", 1, "X", &[])]);
    let judgement = judge_entries(&file, &[EntryKind::Orphan], &[], false);
    assert_eq!(judgement.stale, vec![0]);
    assert!(judgement.changes.is_empty());
    let pruned = judge_entries(&file, &[EntryKind::Orphan], &[], true);
    assert_eq!(pruned.changes.removals, vec![file.entries[0].key()]);
}

#[test]
fn judge_failures_an_entry_the_filter_leaves_out_is_untouched() {
    // An entry whose test does not exist, outside the filter: untouched,
    // not an orphan (D-1974). So is a `js` entry (D-1835).
    let mut js = entry("m", "t", 1, "J", &["1"]);
    js.header.target = Some(EntryTarget::Js);
    let file = file_of(vec![entry("other", "gone", 1, "X", &[]), js]);
    let kinds = [EntryKind::Untouched, EntryKind::Untouched];
    assert_eq!(
        judge_entries(&file, &kinds, &[], true),
        Judgement::default()
    );
    // Kinds shorter than the file leave the rest untouched.
    assert_eq!(judge_entries(&file, &[], &[], true), Judgement::default());
}

#[test]
fn judge_failures_an_unfollowable_entry_is_stale_in_any_test() {
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    for outcome in [RunOutcome::Passed, RunOutcome::Failed] {
        let tests = [run(
            outcome,
            results(1, vec![(0, Verdict::Unfollowable, lines(&["2"]))], vec![]),
        )];
        let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, false);
        assert_eq!(judgement.stale, vec![0], "{outcome:?}");
        assert!(judgement.changes.is_empty());
    }
}

#[test]
fn judge_failures_a_skipped_entry_is_unfollowable_so_stale() {
    // D-1994: std hands back `Unfollowable` for an entry whose case is
    // skipped; it is stale, and pruned with the flag.
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(0, Verdict::Unfollowable, vec![])], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, vec![0]);
    assert_eq!(judgement.changes.removals, vec![file.entries[0].key()]);
}

#[test]
fn judge_failures_a_native_entry_that_cannot_be_followed_is_stale() {
    // D-1992, D-2047: a `native` entry is followed strictly; one that std
    // cannot follow, such as one whose token names `js`, is `Unfollowable`
    // and stale.
    let mut native = entry("m", "t", 1, "W", &["1"]);
    native.header.target = Some(EntryTarget::Native);
    let file = file_of(vec![native]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(0, Verdict::Unfollowable, lines(&["1"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, vec![0]);
    assert_eq!(judgement.changes.removals.len(), 1);
}

#[test]
fn judge_failures_a_passing_entry_with_other_text_is_stale() {
    let file = file_of(vec![entry("m", "t", 1, "X", &["[1]", "2"])]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(0, Verdict::Passed, lines(&["[1]", "3"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, false);
    assert_eq!(judgement.stale, vec![0]);
    assert!(judgement.changes.is_empty());
}

#[test]
fn judge_failures_a_passing_entry_with_its_text_stays() {
    let file = file_of(vec![entry("m", "t", 1, "X", &["[1]", "2"])]);
    for outcome in [RunOutcome::Passed, RunOutcome::Failed] {
        let tests = [run(
            outcome,
            results(1, vec![(0, Verdict::Passed, lines(&["[1]", "2"]))], vec![]),
        )];
        let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
        assert_eq!(judgement, Judgement::default(), "{outcome:?}");
    }
}

#[test]
fn judge_failures_a_passing_entry_without_lines_gets_them() {
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(0, Verdict::Passed, lines(&["[0]"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, false);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(
        judgement.changes.fills,
        vec![(file.entries[0].key(), lines(&["[0]"]))]
    );
    let filled = merge(file, &judgement.changes);
    assert_eq!(filled.entries, vec![entry("m", "t", 1, "X", &["[0]"])]);
}

#[test]
fn judge_failures_a_failing_entry_is_never_stale_and_is_replaced() {
    // D-1974: whatever it drew; D-1973: replaced because its test failed.
    let file = file_of(vec![entry("m", "t", 1, "OLD", &["[9, 9]"])]);
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Failed, lines(&["[9]"]))],
            vec![recorded(1, "NEW", &["[9]"], Some(0))],
        ),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(
        judgement.changes.replacements,
        vec![(file.entries[0].key(), entry("m", "t", 1, "NEW", &["[9]"]))]
    );
    assert_eq!(judgement.changes.additions, Vec::new());
    assert_eq!(judgement.changes.removals, Vec::new());
}

#[test]
fn judge_failures_a_recorded_case_with_a_world_names_its_target() {
    // D-1835, D-2047: a case whose run recorded a world choice names its
    // target in the header, as a new entry and as the replacement of an
    // entry without a word, which then gets the word.
    let file = file_of(vec![entry("m", "t", 1, "OLD", &[])]);
    let with = |target, replaces| Recorded {
        target: Some(target),
        ..recorded(1, "NEW", &["[9]"], replaces)
    };
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Failed, lines(&["[9]"]))],
            vec![
                with(RecordedTarget::Native, Some(0)),
                with(RecordedTarget::Native, None),
                with(RecordedTarget::Js, None),
                recorded(1, "BARE", &[], None),
            ],
        ),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, false);
    let mut native = entry("m", "t", 1, "NEW", &["[9]"]);
    native.header.target = Some(EntryTarget::Native);
    let mut js = native.clone();
    js.header.target = Some(EntryTarget::Js);
    assert_eq!(
        judgement.changes.replacements,
        vec![(file.entries[0].key(), native.clone())]
    );
    assert_eq!(
        judgement.changes.additions,
        vec![native, js, entry("m", "t", 1, "BARE", &[])]
    );
    let merged = merge(file, &judgement.changes);
    assert_eq!(
        render(&merged),
        format!(
            "{COMMENT_LINE}\n\n[m \"t\" 1]\nreplay: BARE\n\n[m \"t\" 1 js]\nreplay: NEW\n\
             draw: [9]\n\n[m \"t\" 1 native]\nreplay: NEW\ndraw: [9]\n"
        ),
        "the replacement and the new native entry merge"
    );
}

#[test]
fn judge_failures_a_failing_test_that_caught_nothing_new_changes_nothing() {
    // The entry failed again and std recorded no smaller case, as after a
    // `property is not deterministic` (D-1995).
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    let tests = [run(
        RunOutcome::Failed,
        results(1, vec![(0, Verdict::Failed, lines(&["1"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement, Judgement::default());
}

#[test]
fn judge_failures_a_passing_test_that_caught_its_property_writes_no_entry() {
    // D-1973: the test catches the property's panic and passes.
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    let tests = [run(
        RunOutcome::Passed,
        results(
            2,
            vec![(0, Verdict::Failed, lines(&["1"]))],
            vec![
                recorded(1, "SMALLER", &["0"], Some(0)),
                recorded(2, "NEW", &["5"], None),
            ],
        ),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement, Judgement::default());
}

#[test]
fn judge_failures_a_failed_test_adds_its_new_cases() {
    let tests = [run(
        RunOutcome::Failed,
        results(2, vec![], vec![recorded(2, "NEW", &["\"a\"", "[]"], None)]),
    )];
    let judgement = judge_entries(&file_of(vec![]), &[], &tests, false);
    assert_eq!(
        judgement.changes.additions,
        vec![entry("m", "t", 2, "NEW", &["\"a\"", "[]"])]
    );
}

#[test]
fn judge_failures_a_replacement_of_another_tests_entry_is_an_addition() {
    let file = file_of(vec![entry("m", "other", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Failed,
        results(1, vec![], vec![recorded(1, "NEW", &[], Some(0))]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Untouched], &tests, false);
    assert_eq!(judgement.changes.replacements, Vec::new());
    assert_eq!(
        judgement.changes.additions,
        vec![entry("m", "t", 1, "NEW", &[])]
    );
}

#[test]
fn judge_failures_skips_a_recorded_case_that_would_not_parse() {
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![],
            vec![
                recorded(0, "A", &[], None),
                recorded(1, "B\nC", &[], None),
                recorded(1, "D", &["x\ny"], None),
                recorded(1, "", &[], None),
                recorded(1, " T", &[], None),
                recorded(1, "T ", &[], None),
                recorded(1, "E", &[" x"], None),
                recorded(1, "F", &["x "], None),
            ],
        ),
    )];
    let judgement = judge_entries(&file_of(vec![]), &[], &tests, false);
    assert!(judgement.changes.is_empty());
}

#[test]
fn judge_failures_an_entry_above_the_started_count_is_stale_when_its_test_passed() {
    let file = file_of(vec![entry("m", "t", 2, "X", &["1"])]);
    let tests = [run(RunOutcome::Passed, results(1, vec![], vec![]))];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, vec![0]);
    assert_eq!(judgement.changes.removals.len(), 1);
}

#[test]
fn judge_failures_a_test_that_failed_before_its_second_property_keeps_entry_2() {
    // D-1974: the test failed in property 1 and never started property 2.
    let file = file_of(vec![
        entry("m", "t", 1, "ONE", &["1"]),
        entry("m", "t", 2, "TWO", &["2"]),
    ]);
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Failed, lines(&["1"]))],
            vec![recorded(1, "ONE_SMALLER", &["0"], Some(0))],
        ),
    )];
    let kinds = [EntryKind::Selected(0), EntryKind::Selected(0)];
    let judgement = judge_entries(&file, &kinds, &tests, true);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(judgement.changes.removals, Vec::new());
    assert_eq!(judgement.changes.replacements.len(), 1);
}

#[test]
fn judge_failures_entries_of_a_property_under_with_replay_are_left_alone() {
    // D-1989: property 1 ran under `with_replay`, so it ran no entry, and
    // the test passed: its entry is neither stale nor filled.
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(RunOutcome::Passed, results(1, vec![], vec![]))];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement, Judgement::default());
}

#[test]
fn judge_failures_entries_after_the_first_failing_entry_are_left_alone() {
    // D-1989: property 1 stopped at its first failing entry, so the second
    // got no verdict, whatever its text.
    let file = file_of(vec![
        entry("m", "t", 1, "A", &["1"]),
        entry("m", "t", 1, "B", &["2"]),
    ]);
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Failed, lines(&["1"]))],
            vec![recorded(1, "A_SMALLER", &["0"], Some(0))],
        ),
    )];
    let kinds = [EntryKind::Selected(0), EntryKind::Selected(0)];
    let judgement = judge_entries(&file, &kinds, &tests, true);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(judgement.changes.replacements.len(), 1);
    assert_eq!(judgement.changes.replacements[0].0, file.entries[0].key());
}

#[test]
fn judge_failures_entries_a_cancellation_or_exit_cut_off_are_left_alone() {
    // D-1985, D-1989: property 1 started and was cut off before its
    // entries ran; the test passed (a caught cancellation) or failed
    // (`process::exit`), and recorded no verdict.
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    for outcome in [RunOutcome::Passed, RunOutcome::Failed] {
        let tests = [run(outcome, results(1, vec![], vec![]))];
        let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
        assert_eq!(judgement, Judgement::default(), "{outcome:?}");
    }
}

#[test]
fn judge_failures_a_test_that_did_not_run_judges_nothing() {
    let file = file_of(vec![entry("m", "t", 5, "X", &["1"])]);
    let tests = [
        run(
            RunOutcome::NotRun,
            results(0, vec![], vec![recorded(1, "N", &[], None)]),
        ),
        TestRun {
            results: None,
            ..run(RunOutcome::Passed, SessionResults::default())
        },
    ];
    for test in 0..2 {
        let judgement = judge_entries(&file, &[EntryKind::Selected(test)], &tests, true);
        assert_eq!(judgement, Judgement::default());
    }
    // A selection that points past the tests judges nothing either.
    let judgement = judge_entries(&file, &[EntryKind::Selected(7)], &tests, true);
    assert_eq!(judgement, Judgement::default());
}

#[test]
fn judge_failures_list_stale_entries_in_the_files_order() {
    let file = file_of(vec![
        entry("m", "z", 1, "Z", &[]),
        entry("m", "t", 1, "KEEP", &["1"]),
        entry("m", "a", 1, "A", &[]),
        entry("m", "t", 3, "LATE", &[]),
    ]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(1, Verdict::Passed, lines(&["1"]))], vec![]),
    )];
    let kinds = [
        EntryKind::Orphan,
        EntryKind::Selected(0),
        EntryKind::Orphan,
        EntryKind::Selected(0),
    ];
    let judgement = judge_entries(&file, &kinds, &tests, false);
    assert_eq!(judgement.stale, vec![0, 2, 3]);
    assert_eq!(judgement.changes.removals, Vec::new());
    let pruned = judge_entries(&file, &kinds, &tests, true);
    let keys: Vec<_> = [0, 2, 3].iter().map(|&i| file.entries[i].key()).collect();
    assert_eq!(pruned.changes.removals, keys);
    let after = merge(file, &pruned.changes);
    assert_eq!(after.entries, vec![entry("m", "t", 1, "KEEP", &["1"])]);
}

#[test]
fn judge_failures_a_failing_entry_without_lines_gets_them_in_a_passing_test() {
    // D-1973: a test that catches its property's panic fills in the lines
    // of the entries that ran.
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Passed,
        results(1, vec![(0, Verdict::Failed, lines(&["[1]"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(
        judgement.changes,
        Changes {
            fills: vec![(file.entries[0].key(), lines(&["[1]"]))],
            ..Changes::default()
        }
    );
}

#[test]
fn judge_failures_a_failing_entry_without_lines_gets_them_in_a_failed_test() {
    // No recorded case replaces it, as when its shrink was cut off.
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Failed,
        results(1, vec![(0, Verdict::Failed, lines(&["[1]"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert_eq!(
        judgement.changes.fills,
        vec![(file.entries[0].key(), lines(&["[1]"]))]
    );
}

#[test]
fn judge_failures_a_not_deterministic_entry_stays_as_it_was() {
    // D-1995: the session hands back no drawn text for it.
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    for outcome in [RunOutcome::Passed, RunOutcome::Failed] {
        let tests = [run(
            outcome,
            results(1, vec![(0, Verdict::Failed, vec![])], vec![]),
        )];
        let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
        assert_eq!(judgement, Judgement::default(), "{outcome:?}");
    }
}

#[test]
fn judge_failures_a_replaced_entry_gets_no_fill() {
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Failed, lines(&["[1, 2]"]))],
            vec![recorded(1, "Y", &["[1]"], Some(0))],
        ),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(
        judgement.changes,
        Changes {
            replacements: vec![(file.entries[0].key(), entry("m", "t", 1, "Y", &["[1]"]))],
            ..Changes::default()
        }
    );
}

#[test]
fn judge_failures_a_fill_that_would_not_parse_back_is_left_out() {
    let file = file_of(vec![entry("m", "t", 1, "X", &[])]);
    for drawn in [
        &["a\nb"][..],
        &["a\rb"],
        &[" x"],
        &["x "],
        &[""],
        &["1", "x\t"],
    ] {
        for verdict in [Verdict::Passed, Verdict::Failed] {
            let tests = [run(
                RunOutcome::Passed,
                results(1, vec![(0, verdict, lines(drawn))], vec![]),
            )];
            let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
            assert_eq!(judgement, Judgement::default(), "{drawn:?} {verdict:?}");
        }
    }
}

#[test]
fn judge_failures_a_passing_entry_with_other_text_is_stale_in_a_failed_test() {
    // Its test failed in a later property.
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    let tests = [run(
        RunOutcome::Failed,
        results(2, vec![(0, Verdict::Passed, lines(&["2"]))], vec![]),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, vec![0]);
    assert_eq!(judgement.changes.removals, vec![file.entries[0].key()]);
}

#[test]
fn judge_failures_prune_keeps_a_replaced_entry_out_of_the_removals() {
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    let tests = [run(
        RunOutcome::Failed,
        results(
            1,
            vec![(0, Verdict::Unfollowable, vec![])],
            vec![recorded(1, "Y", &["0"], Some(0))],
        ),
    )];
    let judgement = judge_entries(&file, &[EntryKind::Selected(0)], &tests, true);
    assert_eq!(judgement.stale, vec![0]);
    assert_eq!(judgement.changes.removals, Vec::new());
    assert_eq!(
        judgement.changes.replacements,
        vec![(file.entries[0].key(), entry("m", "t", 1, "Y", &["0"]))]
    );
}

#[test]
fn judge_failures_the_last_verdict_of_an_entry_counts() {
    let file = file_of(vec![entry("m", "t", 1, "X", &["1"])]);
    let unfollowable = (0, Verdict::Unfollowable, vec![]);
    let passed = (0, Verdict::Passed, lines(&["1"]));
    let judge = |verdicts| {
        let tests = [run(RunOutcome::Passed, results(1, verdicts, vec![]))];
        judge_entries(&file, &[EntryKind::Selected(0)], &tests, false).stale
    };
    assert_eq!(
        judge(vec![unfollowable.clone(), passed.clone()]),
        [0_usize; 0]
    );
    assert_eq!(judge(vec![passed, unfollowable]), vec![0]);
}

#[test]
fn judge_failures_then_write_round_trips_through_the_file() {
    let dir = TempDir::new("judge_write");
    let text = "\
# head

# the bug of issue 12
[m \"t\" 1]
replay: OLD
draw: [3, 1]

[m \"t\" 2]
replay: BARE
";
    std::fs::write(dir.file(), text).unwrap();
    let file = read(dir.path()).unwrap().unwrap();
    let tests = [run(
        RunOutcome::Failed,
        results(
            2,
            vec![
                (0, Verdict::Failed, lines(&["[3, 1]"])),
                (1, Verdict::Passed, lines(&["\"b\""])),
            ],
            vec![recorded(1, "NEW", &["[1]"], Some(0))],
        ),
    )];
    let kinds = [EntryKind::Selected(0), EntryKind::Selected(0)];
    let judgement = judge_entries(&file, &kinds, &tests, false);
    assert_eq!(judgement.stale, [0_usize; 0]);
    assert!(write(dir.path(), &judgement.changes).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.file()).unwrap(),
        "\
# head

# the bug of issue 12
[m \"t\" 1]
replay: NEW
draw: [1]

[m \"t\" 2]
replay: BARE
draw: \"b\"
"
    );
}
