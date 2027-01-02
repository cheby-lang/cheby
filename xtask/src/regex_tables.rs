//! `cargo xtask regex-tables DIR`: writes the Unicode tables at the end of
//! `std/regex.cheby` from the files of the Unicode Character Database in
//! `DIR` (D-3297).
//!
//! The files are those of `https://www.unicode.org/Public/<version>/ucd/`,
//! with `extracted/DerivedBinaryProperties.txt` and `emoji/emoji-data.txt`
//! beside the others. The version is the one that the runtime follows
//! (D-310, D-552), and the command refuses another.
//!
//! A table is one raw string with an entry per set of code points,
//! `|Name|Alias|:data;`, each on lines of its own. The data is a list of
//! numbers, two for each range: how far its start is from the end of the
//! range before, and how many code points follow its start. A number is
//! written in digits of five bits, the lowest first, with the letters of
//! Base64: a digit of 32 or more says that another follows. The table of
//! case folding has runs of four numbers: how far the first code point is
//! from that of the run before, how many follow it, the step between two,
//! and the distance to what they fold to, doubled and with the sign in the
//! lowest bit.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "every number is a code point, a count of them or a distance, below 2^23"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cheby_test_support::repo_root;

/// The line of `std/regex.cheby` after which the tables follow.
const MARK: &str = "// Tables, written by `cargo xtask regex-tables`; do not edit.\n";

/// The digits of a number, as in Base64.
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The properties of `\p{…}` that are no category and no script: those that
/// ECMAScript has, but for `Any`, `ASCII` and `Assigned`, which
/// `std/regex.cheby` computes. Each is a long name and its short one, the
/// same when there is none.
const PROPERTIES: &[(&str, &str)] = &[
    ("ASCII_Hex_Digit", "AHex"),
    ("Alphabetic", "Alpha"),
    ("Bidi_Control", "Bidi_C"),
    ("Bidi_Mirrored", "Bidi_M"),
    ("Case_Ignorable", "CI"),
    ("Cased", "Cased"),
    ("Changes_When_Casefolded", "CWCF"),
    ("Changes_When_Casemapped", "CWCM"),
    ("Changes_When_Lowercased", "CWL"),
    ("Changes_When_NFKC_Casefolded", "CWKCF"),
    ("Changes_When_Titlecased", "CWT"),
    ("Changes_When_Uppercased", "CWU"),
    ("Dash", "Dash"),
    ("Default_Ignorable_Code_Point", "DI"),
    ("Deprecated", "Dep"),
    ("Diacritic", "Dia"),
    ("Emoji", "Emoji"),
    ("Emoji_Component", "EComp"),
    ("Emoji_Modifier", "EMod"),
    ("Emoji_Modifier_Base", "EBase"),
    ("Emoji_Presentation", "EPres"),
    ("Extended_Pictographic", "ExtPict"),
    ("Extender", "Ext"),
    ("Grapheme_Base", "Gr_Base"),
    ("Grapheme_Extend", "Gr_Ext"),
    ("Hex_Digit", "Hex"),
    ("IDS_Binary_Operator", "IDSB"),
    ("IDS_Trinary_Operator", "IDST"),
    ("ID_Continue", "IDC"),
    ("ID_Start", "IDS"),
    ("Ideographic", "Ideo"),
    ("Join_Control", "Join_C"),
    ("Logical_Order_Exception", "LOE"),
    ("Lowercase", "Lower"),
    ("Math", "Math"),
    ("Noncharacter_Code_Point", "NChar"),
    ("Pattern_Syntax", "Pat_Syn"),
    ("Pattern_White_Space", "Pat_WS"),
    ("Quotation_Mark", "QMark"),
    ("Radical", "Radical"),
    ("Regional_Indicator", "RI"),
    ("Sentence_Terminal", "STerm"),
    ("Soft_Dotted", "SD"),
    ("Terminal_Punctuation", "Term"),
    ("Unified_Ideograph", "UIdeo"),
    ("Uppercase", "Upper"),
    ("Variation_Selector", "VS"),
    ("White_Space", "space"),
    ("XID_Continue", "XIDC"),
    ("XID_Start", "XIDS"),
];

/// The general categories of one kind each. `std/regex.cheby` joins them
/// into `L`, `M` and the other groups, and `Cn` is what none of them has.
const CATEGORIES: &[(&str, &str)] = &[
    ("Lu", "Uppercase_Letter"),
    ("Ll", "Lowercase_Letter"),
    ("Lt", "Titlecase_Letter"),
    ("Lm", "Modifier_Letter"),
    ("Lo", "Other_Letter"),
    ("Mn", "Nonspacing_Mark"),
    ("Mc", "Spacing_Mark"),
    ("Me", "Enclosing_Mark"),
    ("Nd", "Decimal_Number"),
    ("Nl", "Letter_Number"),
    ("No", "Other_Number"),
    ("Pc", "Connector_Punctuation"),
    ("Pd", "Dash_Punctuation"),
    ("Ps", "Open_Punctuation"),
    ("Pe", "Close_Punctuation"),
    ("Pi", "Initial_Punctuation"),
    ("Pf", "Final_Punctuation"),
    ("Po", "Other_Punctuation"),
    ("Sm", "Math_Symbol"),
    ("Sc", "Currency_Symbol"),
    ("Sk", "Modifier_Symbol"),
    ("So", "Other_Symbol"),
    ("Zs", "Space_Separator"),
    ("Zl", "Line_Separator"),
    ("Zp", "Paragraph_Separator"),
    ("Cc", "Control"),
    ("Cf", "Format"),
    ("Co", "Private_Use"),
];

/// Ranges of code points, both ends included, sorted and apart.
type Ranges = Vec<(u32, u32)>;

/// The path of `std/regex.cheby`.
fn module() -> PathBuf {
    repo_root().join("std/regex.cheby")
}

/// Writes the tables from the files in `dir`.
///
/// # Errors
///
/// A file that is missing or not as expected, another version of Unicode, or
/// a `std/regex.cheby` without the line of [`MARK`].
pub(crate) fn run(dir: &Path) -> Result<(), String> {
    let tables = tables(dir)?;
    let path = module();
    let source = read(&path)?;
    let (code, _) = source
        .split_once(MARK)
        .ok_or_else(|| format!("{} has no line `{}`", path.display(), MARK.trim_end()))?;
    let text = format!("{code}{MARK}{tables}");
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    println!(
        "wrote {} bytes of tables to {}",
        tables.len(),
        path.display()
    );
    Ok(())
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The Cheby source of the four tables.
fn tables(dir: &Path) -> Result<String, String> {
    let (major, minor, update) = char::UNICODE_VERSION;
    let version = format!("{major}.{minor}.{update}");
    let core = read(&dir.join("DerivedCoreProperties.txt"))?;
    let first = core.lines().next().unwrap_or_default();
    if !first.contains(&version) {
        return Err(format!(
            "the runtime follows Unicode {version}, and {} has `{first}`",
            dir.display()
        ));
    }
    let mut properties = BTreeMap::new();
    for (file, text) in [
        ("DerivedCoreProperties.txt", core),
        ("PropList.txt", read(&dir.join("PropList.txt"))?),
        ("emoji-data.txt", read(&dir.join("emoji-data.txt"))?),
        (
            "DerivedBinaryProperties.txt",
            read(&dir.join("DerivedBinaryProperties.txt"))?,
        ),
        (
            "DerivedNormalizationProps.txt",
            read(&dir.join("DerivedNormalizationProps.txt"))?,
        ),
    ] {
        collect(&text, &mut properties).map_err(|line| format!("{file}: `{line}`"))?;
    }
    let mut scripts = BTreeMap::new();
    collect(&read(&dir.join("Scripts.txt"))?, &mut scripts)
        .map_err(|line| format!("Scripts.txt: `{line}`"))?;
    let categories = categories(&read(&dir.join("UnicodeData.txt"))?)?;
    let aliases = read(&dir.join("PropertyValueAliases.txt"))?;

    let mut out = format!("\n// They have Unicode {version}, the runtime's version (D-310).\n");
    let entries = CATEGORIES
        .iter()
        .map(|&(short, long)| Ok((vec![short, long], set(&categories, short)?)))
        .collect::<Result<Vec<_>, String>>()?;
    table(
        &mut out,
        "categories",
        "The general categories, without `Cn` and the groups.",
        &entries,
    );
    let entries = PROPERTIES
        .iter()
        .map(|&(long, short)| {
            let names = if long == short {
                vec![long]
            } else {
                vec![long, short]
            };
            Ok((names, set(&properties, long)?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    table(
        &mut out,
        "properties",
        "The properties that are not categories or scripts.",
        &entries,
    );
    let entries = scripts
        .iter()
        .filter(|(long, _)| long.as_str() != "Unknown")
        .map(|(long, points)| {
            let mut names: Vec<&str> = aliases
                .lines()
                .filter_map(|line| line.strip_prefix("sc "))
                .map(|line| line.split(';').skip(1).map(str::trim).collect::<Vec<_>>())
                .find(|names| names.contains(&long.as_str()))
                .ok_or_else(|| format!("PropertyValueAliases.txt has no script `{long}`"))?;
            names.sort_unstable();
            names.dedup();
            Ok((names, ranges(points)))
        })
        .collect::<Result<Vec<_>, String>>()?;
    table(&mut out, "scripts", "The scripts.", &entries);
    folding(&mut out, &read(&dir.join("CaseFolding.txt"))?)?;
    Ok(out)
}

/// The set `name` as ranges.
fn set(sets: &BTreeMap<String, BTreeSet<u32>>, name: &str) -> Result<Ranges, String> {
    let points = sets
        .get(name)
        .ok_or_else(|| format!("the files have no `{name}`"))?;
    Ok(ranges(points))
}

/// Adds the lines `first..last ; Name` of `text` to `sets`. A line with a
/// second value, such as those of `InCB`, is no binary property.
fn collect(text: &str, sets: &mut BTreeMap<String, BTreeSet<u32>>) -> Result<(), String> {
    for line in text.lines() {
        let data = line.split('#').next().unwrap_or_default();
        let fields: Vec<&str> = data.split(';').map(str::trim).collect();
        let [points, name] = fields[..] else { continue };
        let (first, last) = points.split_once("..").unwrap_or((points, points));
        let number = |digits| u32::from_str_radix(digits, 16).map_err(|_| line.to_owned());
        sets.entry(name.to_owned())
            .or_default()
            .extend(number(first)?..=number(last)?);
    }
    Ok(())
}

/// The code points of each category in `UnicodeData.txt`.
fn categories(text: &str) -> Result<BTreeMap<String, BTreeSet<u32>>, String> {
    let mut sets: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut start = None;
    for line in text.lines() {
        let mut fields = line.split(';');
        let (Some(point), Some(name), Some(category)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(format!("UnicodeData.txt: `{line}`"));
        };
        let point =
            u32::from_str_radix(point, 16).map_err(|_| format!("UnicodeData.txt: `{line}`"))?;
        if name.ends_with(", First>") {
            start = Some(point);
            continue;
        }
        let first = start.take().unwrap_or(point);
        sets.entry(category.to_owned())
            .or_default()
            .extend(first..=point);
    }
    Ok(sets)
}

fn ranges(points: &BTreeSet<u32>) -> Ranges {
    let mut out: Ranges = Vec::new();
    for &point in points {
        match out.last_mut() {
            Some((_, last)) if *last + 1 == point => *last = point,
            _ => out.push((point, point)),
        }
    }
    out
}

/// The digit of `value`, which is below 64.
#[expect(
    clippy::indexing_slicing,
    clippy::as_conversions,
    reason = "there are 64 digits, and a usize has at least 32 bits"
)]
fn digit(value: u32) -> char {
    char::from(DIGITS[value as usize])
}

/// Appends the digits of `number`.
fn digits(out: &mut String, mut number: u32) {
    while number >= 32 {
        out.push(digit(number % 32 + 32));
        number /= 32;
    }
    out.push(digit(number));
}

/// Appends `data` after `head`, in lines of at most 100 columns.
fn wrapped(out: &mut String, head: &str, data: &str) {
    out.push_str(head);
    let mut room = 100_usize.saturating_sub(head.len());
    for digit in data.chars() {
        if room == 0 {
            out.push('\n');
            room = 100;
        }
        out.push(digit);
        room -= 1;
    }
}

fn table(out: &mut String, name: &str, comment: &str, entries: &[(Vec<&str>, Ranges)]) {
    let _ = write!(out, "\n/// {comment}\npriv const {name}: String = r\"\n");
    for (names, ranges) in entries {
        let mut data = String::new();
        let mut from = 0;
        for &(first, last) in ranges {
            digits(&mut data, first - from);
            digits(&mut data, last - first);
            from = last;
        }
        wrapped(out, &format!("|{}|:", names.join("|")), &data);
        out.push_str(";\n");
    }
    out.push_str("\"\n");
}

/// Appends the table of simple case folding: the lines of `CaseFolding.txt`
/// with the status `C` or `S`.
fn folding(out: &mut String, text: &str) -> Result<(), String> {
    let mut runs: Vec<(u32, u32, u32, i64)> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(';').map(str::trim).collect();
        let [from, "C" | "S", to, ..] = fields[..] else {
            continue;
        };
        let number = |digits| {
            u32::from_str_radix(digits, 16).map_err(|_| format!("CaseFolding.txt: `{line}`"))
        };
        let (from, to) = (number(from)?, number(to)?);
        let delta = i64::from(to) - i64::from(from);
        match runs.last_mut() {
            Some((first, more, step, by)) if *by == delta && *more == 0 && from - *first <= 2 => {
                *step = from - *first;
                *more = 1;
            }
            Some((first, more, step, by))
                if *by == delta && *more > 0 && *first + (*more + 1) * *step == from =>
            {
                *more += 1;
            }
            _ => runs.push((from, 0, 1, delta)),
        }
    }
    let mut data = String::new();
    let mut before = 0;
    for (first, more, step, by) in runs {
        digits(&mut data, first - before);
        digits(&mut data, more);
        digits(&mut data, step);
        let size = u32::try_from(by.unsigned_abs()).map_err(|error| error.to_string())?;
        digits(&mut data, size * 2 + u32::from(by < 0));
        before = first;
    }
    out.push_str("\n/// Simple case folding, the statuses `C` and `S` of `CaseFolding.txt`.\n");
    out.push_str("priv const folding: String = r\"\n");
    wrapped(out, "", &data);
    out.push_str(";\n\"\n");
    Ok(())
}
