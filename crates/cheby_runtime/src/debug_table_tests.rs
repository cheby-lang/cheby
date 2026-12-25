//! The formatters for GDB and LLDB against the runtime (D-2481, D-3218):
//! `python3` runs the reader of `cheby_debug.py` on this process's memory,
//! and each value's text is the one that debug printing writes.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::ptr;

use super::*;
use crate::abi::Word;
use crate::generic::debug_string;
use crate::hamt::Collection;
use crate::image::debug_table;
use crate::{hamt, list, values};

/// Reads the formatters' source from standard input, then a line for each
/// value. It asks for memory with `r <address> <size>` and answers a value
/// with `t <text in hex>`.
const HOST: &str = r#"
import sys
source = bytes.fromhex(sys.stdin.readline()).decode()
scope = {"__name__": "cheby_debug"}
exec(compile(source, "cheby_debug.py", "exec"), scope)
table = int(sys.stdin.readline())
def read(address, size):
    print("r", address, size, flush=True)
    data = bytes.fromhex(sys.stdin.readline())
    if len(data) != size:
        raise ValueError()
    return data
values = scope["Values"](read, lambda: table)
for line in sys.stdin:
    print("t", values.show(int(line)).encode().hex(), flush=True)
"#;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").unwrap();
        out
    })
}

/// The texts the formatters give for `words`, or `None` without `python3`,
/// which CI has.
fn shown(words: &[Word]) -> Option<Vec<String>> {
    let child = Command::new("python3")
        .args(["-I", "-c", HOST])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        assert!(std::env::var_os("CI").is_none(), "CI has no python3");
        eprintln!("no python3: the formatters are not run");
        return None;
    };
    let mut to = child.stdin.take().unwrap();
    let mut from = BufReader::new(child.stdout.take().unwrap());
    let source = include_str!("../../cheby_link/src/debuggers/cheby_debug.py");
    writeln!(to, "{}", hex(source.as_bytes())).unwrap();
    let table = ptr::from_ref(&debug_table::cheby_rt_debug_layouts).expose_provenance();
    writeln!(to, "{table}").unwrap();
    let mut out = Vec::new();
    for word in words {
        writeln!(to, "{word}").unwrap();
        loop {
            let mut line = String::new();
            from.read_line(&mut line).unwrap();
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts[..] {
                ["r", address, size] => {
                    let address: usize = address.parse().unwrap();
                    let size: usize = size.parse().unwrap();
                    // SAFETY: the formatters read what the layouts say of
                    // live values, which nothing changes meanwhile.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(
                            ptr::with_exposed_provenance::<u8>(address),
                            size,
                        )
                    };
                    writeln!(to, "{}", hex(bytes)).unwrap();
                }
                ["t", text] => {
                    let bytes = text
                        .as_bytes()
                        .chunks(2)
                        .map(|pair| str::from_utf8(pair).unwrap())
                        .map(|pair| u8::from_str_radix(pair, 16).unwrap())
                        .collect();
                    out.push(String::from_utf8(bytes).unwrap());
                    break;
                }
                _ => panic!("the formatters stopped: {line}"),
            }
        }
    }
    drop(to);
    assert!(child.wait().unwrap().success());
    Some(out)
}

/// An object of the constructor whose layout word is `layout_word`, with
/// `fields`.
fn object(layout_word: *mut u64, fields: &[u64]) -> Word {
    let mut words = vec![read(layout_word)];
    words.extend(fields);
    let words = Box::leak(words.into_boxed_slice());
    u64::try_from(words.as_ptr().expose_provenance()).unwrap()
}

/// Every kind of value: the formatters print what debug printing writes
/// (D-2481).
#[test]
fn debug_formatters_agree_with_debug_printing() {
    let secret = TestType {
        name: "std::secret::Secret",
        key: layout::type_key("std::secret", "Secret"),
        ctors: vec![TestCtor {
            name: "std::secret::Secret::Secret",
            ctor_name: "Secret",
            record: false,
            fields: vec![(FieldKind::Value, None, 8)],
        }],
    };
    let mut types = shape_and_pair();
    types.push(secret);
    let externals = [("Db", layout::type_key("app::debugged", "Db"))];
    let (record, words) =
        types_record_with(&types, Vec::new(), &|_, _, _, _| {}, &externals, |_| {});
    install(&image(&[record])).unwrap();

    let int = values::int_word;
    let text = values::string;
    let ints = |n: i64| list::from_iter((0..n).map(int));
    let mut all = Vec::new();
    all.extend([0, 1, -1, 42, i64::MAX, i64::MIN, 1 << 61, -(1 << 62)].map(int));
    all.extend([0, u64::MAX, 1 << 63].map(values::u64_word));
    for float in [
        0.0,
        -0.0,
        1.0,
        1.5,
        0.1,
        1e20,
        1e21,
        1.25e-7,
        1e-6,
        f64::MAX,
        5e-324,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        123_456.789,
    ] {
        all.push(values::f64_word(float));
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "any `F32` will do"
        )]
        all.push(values::f32_word(float as f32));
    }
    all.extend(
        [
            "",
            "plain",
            "a \"b\" \\ {c} \n\t\r",
            "\u{1}\u{7f}\u{85}",
            "žluťoučký 🐎",
        ]
        .map(text),
    );
    all.push(values::bytes(b"\x00f\xff"));
    all.extend([values::nil(), values::bool_word(true), values::none()]);
    all.push(values::bool_word(false));
    all.push(values::some(values::ok(text("deep"))));
    all.push(values::err(int(3)));
    all.push(values::order(std::cmp::Ordering::Less));
    all.push(values::tuple(&[int(1), text("two")]));
    all.push(values::tuple(&(0..150).map(int).collect::<Vec<_>>()));
    all.extend([0, 1, 5, 33, 170].map(ints));

    // A list whose first and last elements are in the leaves of its root.
    let mut grown = ints(150);
    for n in 0..20 {
        // SAFETY: a live list, given up, and an element of its own.
        grown = unsafe { list::cheby_rt_list_push(ptr::null_mut(), grown, int(1000 + n)) };
        // SAFETY: as above.
        grown = unsafe { list::cheby_rt_list_prepend(ptr::null_mut(), grown, int(-n)) };
    }
    all.push(grown);
    for n in [0, 1, 7, 150] {
        let entries = (0..n).map(|k| (text(&format!("k{k}")), Some(ints(k % 3))));
        all.push(hamt::from_entries(Collection::Map, 7, entries));
        let entries = (0..n).map(|k| (int(k), None));
        all.push(hamt::from_entries(Collection::Set, 7, entries));
    }
    // Keys whose hashes are the same, in a node of their own.
    let saved = crate::tls::set_hash_mask(0);
    let entries = (0..5).map(|k| (int(k), Some(text("same"))));
    all.push(hamt::from_entries(Collection::Map, 7, entries));
    crate::tls::set_hash_mask(saved);

    // The program's own constructors: a record, a positional one whose
    // fields are out of order, one without fields, and a value of an
    // external type.
    let shape = &words[0];
    all.push(object(shape[0].0, &[text("mid"), 2.5_f64.to_bits()]));
    all.push(object(shape[1].0, &[text("side"), 7_i64.cast_unsigned()]));
    all.push(u64::try_from(shape[2].1.expose_provenance()).unwrap());
    let pair = object(words[1][0].0, &[all[0], ints(3)]);
    all.push(list::from_iter([pair, pair]));
    let db = layout::external_by_key(externals[0].1).unwrap();
    all.push({
        let words = Box::leak(Box::new([abi::header(1, 0, db), 0]));
        u64::try_from(words.as_ptr().expose_provenance()).unwrap()
    });

    let Some(shown) = shown(&all) else { return };
    for (word, shown) in all.iter().zip(shown) {
        // SAFETY: a live value.
        assert_eq!(shown, unsafe { debug_string(*word) });
    }
}

/// What the formatters do not print as the program does (D-3218): a secret,
/// what is past the limits, and a word that is no value.
#[test]
fn debug_formatters_cut_hide_and_refuse() {
    let secret = TestType {
        name: "std::secret::Secret",
        key: layout::type_key("std::secret", "Secret"),
        ctors: vec![TestCtor {
            name: "std::secret::Secret::Secret",
            ctor_name: "Secret",
            record: false,
            fields: vec![(FieldKind::Value, None, 8)],
        }],
    };
    let (record, words) = types_record(&[secret], Vec::new(), &|_, _, _, _| {});
    install(&image(&[record])).unwrap();
    let hidden = object(words[0][0].0, &[values::string("hunter2")]);
    let long = list::from_iter((0..100_000).map(values::int_word));
    let deep = (0..100).fold(values::none(), |inner, _| values::some(inner));
    let Some(shown) = shown(&[hidden, long, deep, 0, 0xdead_bee2]) else {
        return;
    };
    assert_eq!(shown[0], "<Secret>");
    assert!(shown[1].starts_with("[0, 1, 2, "), "{}", shown[1]);
    assert!(shown[1].ends_with(", 198, 199, ...]"), "{}", shown[1]);
    assert!(shown[2].contains("Some(...)"), "{}", shown[2]);
    assert_eq!(shown[3], "<no value: 0x0>");
    assert_eq!(shown[4], "<no value: 0xdeadbee2>");
}
