//! The names of generated items (js-backend.md §2). Each is built from a path
//! alone, so that a unit names an item of another unit without its record.
//!
//! A path's `::` becomes `$`, which no Cheby name contains. What the compiler
//! makes itself, such as a static dictionary, has `$$` after the module, so it
//! meets no item.

/// The name of `item` of `module`.
pub(crate) fn item(module: &str, item: &str) -> String {
    if module.is_empty() {
        mangled(item)
    } else {
        format!("{}${}", module_part(module), mangled(item))
    }
}

/// The name of what the compiler makes in `module`: `what` says what it is.
pub(crate) fn made(module: &str, what: &str) -> String {
    format!("{}$${}", module_part(module), mangled(what))
}

/// The part of a name that is the module `module`. The first segment of a
/// dependency's module holds its major, `geometry#0.1`, and may be a URL:
/// the major becomes a part of its own, which no Cheby name is, since it
/// starts with a digit.
fn module_part(module: &str) -> String {
    let (package, rest) = module.split_once("::").unwrap_or((module, ""));
    let mut out = match package.split_once('#') {
        Some((name, major)) => format!("{}${}", mangled(name), mangled(major)),
        None => mangled(package),
    };
    if !rest.is_empty() {
        out.push('$');
        out.push_str(&rest.replace("::", "$"));
    }
    out
}

/// The directory of a package in a build's output: its name, or for a
/// dependency what no import specifier gives a meaning of its own,
/// `geometry@0.1` and `github.com-ann-shapes@1`. `identity` is the first
/// segment of the paths of its modules.
#[must_use]
pub fn package_dir(identity: &str) -> String {
    identity.replace('/', "-").replace('#', "@")
}

/// `text` as a part of a name: what no name may contain becomes `_`.
fn mangled(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("::", "$").chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let end = out.trim_end_matches('_').len();
    if end > 0 && end < out.len() {
        out.truncate(end);
    }
    out
}

/// The words that JS does not take as the name of a variable in a module, and
/// the globals that generated code reads. Sorted.
const RESERVED: [&str; 54] = [
    "arguments",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "get",
    "globalThis",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "set",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

/// Whether a variable cannot have the name `name`.
pub(crate) fn is_reserved(name: &str) -> bool {
    RESERVED.binary_search(&name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_named_by_their_path() {
        assert_eq!(item("geo::shapes", "area"), "geo$shapes$area");
        assert_eq!(item("geo", "Shape::area"), "geo$Shape$area");
        assert_eq!(made("app", "Show$List<Int>"), "app$$Show$List_Int");
        assert_eq!(made("app", "(Int, String)"), "app$$_Int_String");
    }

    #[test]
    fn dependencies_are_named_by_their_identity() {
        assert_eq!(
            item("geometry#0.1::shape", "area"),
            "geometry$0_1$shape$area"
        );
        assert_eq!(
            item("github.com/ann/shapes#2", "area"),
            "github_com_ann_shapes$2$area"
        );
        assert_eq!(package_dir("geometry#0.1"), "geometry@0.1");
        assert_eq!(
            package_dir("github.com/ann/shapes#2"),
            "github.com-ann-shapes@2"
        );
    }

    #[test]
    fn the_reserved_words_are_sorted() {
        assert!(RESERVED.is_sorted());
        assert!(is_reserved("yield"));
        assert!(!is_reserved("area"));
    }
}
