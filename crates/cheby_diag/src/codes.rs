//! The registry of diagnostic codes (D-419) and their explanations (D-420).
//!
//! Every code the compiler can emit is listed here once, in order, with a
//! descriptive constant name and a one-line summary. Its long explanation
//! is `docs/diagnostics/<CODE>.md`, embedded at build time, so a code
//! without a file does not compile, and a test checks that there is no file
//! without a code.
//!
//! To add a code: append a line to the table below with the next number,
//! and add its explanation file in the same change. Codes are never reused
//! or renumbered. When a check is removed, its line and file stay, and the
//! file says that the code is no longer emitted.

use std::fmt;

use crate::diagnostic::Severity;

/// A diagnostic code: `E` and four digits for an error, `W` and four digits
/// for a warning (D-419).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code {
    severity: Severity,
    number: u16,
}

impl Code {
    const fn new(severity: Severity, number: u16) -> Self {
        Self { severity, number }
    }

    #[must_use]
    pub const fn severity(self) -> Severity {
        self.severity
    }

    #[must_use]
    pub const fn number(self) -> u16 {
        self.number
    }

    /// Reads a code written like `E0012` or `W0003`. The code need not be
    /// registered; see [`lookup`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (severity, digits) = if let Some(digits) = text.strip_prefix('E') {
            (Severity::Error, digits)
        } else {
            (Severity::Warning, text.strip_prefix('W')?)
        };
        if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number = digits.parse().ok().filter(|&n| n != 0)?;
        Some(Self::new(severity, number))
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letter = match self.severity {
            Severity::Error => 'E',
            Severity::Warning => 'W',
        };
        write!(f, "{letter}{:04}", self.number)
    }
}

/// A registered code with its explanation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeInfo {
    pub code: Code,
    /// The constant's name in this module, such as `SYNTAX_ERROR`.
    pub name: &'static str,
    /// One line saying what the code is about.
    pub summary: &'static str,
    /// The text of `docs/diagnostics/<CODE>.md`.
    pub explanation: &'static str,
}

/// The registered code `code`, if any.
#[must_use]
pub fn lookup(code: Code) -> Option<&'static CodeInfo> {
    ALL.iter().find(|info| info.code == code)
}

/// The long explanation of `code`, printed by `cheby explain` (D-420).
#[must_use]
pub fn explanation(code: Code) -> Option<&'static str> {
    lookup(code).map(|info| info.explanation)
}

macro_rules! codes {
    ($( $code:ident $severity:ident $number:literal $name:ident $summary:literal; )*) => {
        $(
            #[doc = concat!("`", stringify!($code), "`: ", $summary, ".")]
            pub const $name: Code = Code::new(Severity::$severity, $number);
        )*

        /// Every registered code, in code order (errors, then warnings).
        pub static ALL: &[CodeInfo] = &[
            $(
                CodeInfo {
                    code: $name,
                    name: stringify!($name),
                    summary: $summary,
                    explanation: include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../docs/diagnostics/",
                        stringify!($code),
                        ".md"
                    )),
                },
            )*
        ];

        #[cfg(test)]
        const SPELLINGS: &[(&str, Code)] = &[$( (stringify!($code), $name), )*];
    };
}

codes! {
    // Lexical structure (chapter 2).
    E0001 Error 1 INVALID_UTF8 "source file is not valid UTF-8";
    E0002 Error 2 LONE_CARRIAGE_RETURN "carriage return not followed by a line feed";
    E0003 Error 3 UNEXPECTED_CHARACTER "character that cannot start a token";
    E0004 Error 4 BLOCK_COMMENT "block comment";
    E0005 Error 5 NON_ASCII_IDENTIFIER "identifier with a non-ASCII character";
    E0006 Error 6 NAMING_CONVENTION "identifier that breaks the naming convention";
    E0007 Error 7 RESERVED_WORD "reserved word used as a name";
    E0008 Error 8 MALFORMED_NUMBER "malformed numeric literal";
    E0009 Error 9 NUMBER_SUFFIX "numeric literal with a suffix";
    E0010 Error 10 UNTERMINATED_STRING "string literal without its closing quote";
    E0011 Error 11 INVALID_ESCAPE "invalid escape sequence";
    E0012 Error 12 INVALID_INTERPOLATION "invalid string interpolation";
    // Grammar.
    E0013 Error 13 SYNTAX_ERROR "syntax error";
    E0014 Error 14 UNEXPECTED_LINE_BREAK "line break where the line does not continue";
    E0015 Error 15 UNCLOSED_DELIMITER "unclosed delimiter";
    E0016 Error 16 NESTING_TOO_DEEP "code nested too deeply";
    E0017 Error 17 MISPLACED_DOC_COMMENT "doc comment that documents nothing";
    E0018 Error 18 MODULE_ORDER "module header out of order";
    E0019 Error 19 DANGLING_ATTRIBUTE "attribute not attached to an item";
    // Declarations (chapter 4).
    E0020 Error 20 MISSING_TYPE_ANNOTATION "missing type annotation in a signature";
    E0021 Error 21 PATTERN_IN_TOP_LEVEL_PARAM "pattern as a top-level function parameter";
    E0022 Error 22 INVALID_EXPOSED "`exposed` without `pub` or on something other than a type";
    E0023 Error 23 INVALID_BOUND "bound or type argument where none is allowed";
    // Expressions (chapter 5).
    E0024 Error 24 TUPLE_INDEX "positional tuple access";
    E0025 Error 25 MISPLACED_HOLE "`_` that is not a whole call argument";
    E0026 Error 26 MULTIPLE_HOLES "more than one `_` in one argument list";
    E0027 Error 27 SOLE_HOLE "call whose only argument is `_`";
    E0028 Error 28 PIPE_WITHOUT_HOLE "pipe into a call without a `_`";
    E0029 Error 29 CHAINED_COMPARISON "chained comparison";
    E0030 Error 30 SHORT_TUPLE "tuple with fewer than two elements";
    E0031 Error 31 INVALID_RECORD_UPDATE "malformed record update";
    // Patterns (chapter 6).
    E0032 Error 32 MISPLACED_REST "misplaced rest pattern";
    E0033 Error 33 FLOAT_PATTERN "float literal pattern";
    E0034 Error 34 INTERPOLATED_PATTERN "interpolation in a string pattern";
    E0035 Error 35 SUBJECTLESS_CASE_DEFAULT "subjectless `case` without a final `_` arm";
    // Packages (chapters 7 and 13).
    E0036 Error 36 INVALID_MANIFEST "invalid `cheby.toml`";
    E0037 Error 37 INVALID_MODULE_NAME "module file or directory name that is not a valid name";
    // Support (M1 phases in progress).
    E0038 Error 38 NOT_SUPPORTED_YET "construct the compiler does not support yet";
    // Modules and names (chapter 7).
    E0039 Error 39 UNRESOLVED_IMPORT "import of a module or package that does not exist";
    E0040 Error 40 IMPORT_CYCLE "modules that import each other in a cycle";
    E0041 Error 41 DUPLICATE_NAME "name declared or imported twice in one module";
    E0042 Error 42 UNRESOLVED_NAME "name that does not refer to anything usable here";
    E0043 Error 43 PRIVATE_ITEM "item that is not visible from this module";
    E0044 Error 44 SHADOWED_NAME "binding that reuses a name already in scope";
    E0045 Error 45 INVALID_ATTRIBUTE "unknown, malformed, duplicated or misplaced attribute";
    E0046 Error 46 MISSING_BODY "function without a body or an `@external`";
    // Types (chapter 3).
    E0047 Error 47 TYPE_MISMATCH "mismatched types";
    E0048 Error 48 WRONG_ARGUMENT_COUNT "call with the wrong number of arguments";
    E0049 Error 49 NOT_A_FUNCTION "call of a value that is not a function";
    // Declarations (chapter 4).
    E0050 Error 50 INVALID_MAIN "`main` without the signature of an entry point";
    // Types (chapter 3).
    E0051 Error 51 WRONG_TYPE_ARGUMENT_COUNT "type with the wrong number of type arguments";
    E0052 Error 52 NOT_A_TYPE "interface where a type is expected, or a type where an interface is expected";
    // Foreign functions (chapter 12).
    E0053 Error 53 UNRESOLVED_NATIVE_SYMBOL "native symbol of an `@external` that is not defined";
    E0054 Error 54 CONFLICTING_NATIVE_SYMBOL "native symbol bound with two different C signatures";
    E0055 Error 55 RESERVED_NATIVE_SYMBOL "native symbol reserved for the toolchain";
    // Expressions and patterns (chapters 5 and 6).
    E0056 Error 56 SPACED_NEGATIVE_LITERAL "space between `-` and the number of a negative literal";
    // Types (chapter 3).
    E0057 Error 57 TYPE_ANNOTATION_NEEDED "type that nothing in the body determines";
    // Records and fields (chapter 5).
    E0058 Error 58 UNKNOWN_FIELD "field that the type does not have, or that not every variant has with one type";
    E0059 Error 59 INVALID_RECORD "record construction or update with missing, repeated or unknown fields, or a named-field constructor called positionally or used as a value";
    // Patterns (chapter 6).
    E0060 Error 60 REFUTABLE_PATTERN "refutable pattern where an irrefutable one is required";
    E0061 Error 61 NON_EXHAUSTIVE_CASE "`case` that does not cover every value";
    E0062 Error 62 ALTERNATIVE_BINDINGS "alternatives of a pattern that bind different names";
    // Interfaces (chapter 8).
    E0063 Error 63 UNSATISFIED_INTERFACE "type that does not satisfy a required interface";
    E0064 Error 64 NOT_OBJECT_SAFE "`dyn I` where a function of `I` uses `Self` other than as its first parameter";
    E0065 Error 65 DYN_NEEDS_BOUND "conversion to `dyn` of a value whose type mentions an unbounded type parameter";
    E0066 Error 66 INVALID_INTERFACE "interface declaration that breaks a rule of interface declarations or embedding";
    // Targets (chapter 12).
    E0067 Error 67 TARGET_MISMATCH "use of an item that does not exist on every target the using code runs on";
    // Declarations (chapter 4).
    E0068 Error 68 INVALID_CONSTANT_TYPE "constant whose type contains a function, `dyn`, or an external or handle type";
    E0069 Error 69 CONSTANT_CYCLE "constants that refer to each other in a cycle";
    E0070 Error 70 INVALID_ALIAS "type alias that refers to itself or leaves a type parameter unused";
    // Expressions (chapter 5).
    E0071 Error 71 LITERAL_OUT_OF_RANGE "numeric literal that does not fit its type";
    E0072 Error 72 INVALID_OPERAND "non-overloadable operator applied to a type it is not defined for";
    // Declarations (chapter 4).
    E0073 Error 73 INVALID_TEST_RESULT "test body whose type is neither `Nil` nor `Result<Nil, E>`";
    E0074 Error 74 LESS_VISIBLE_IN_SIGNATURE "signature that mentions a type or interface less visible than its item";
    // Constant evaluation (§4.5, §13.9, D-533).
    E0075 Error 75 CONSTANT_PANICKED "constant whose initializer panicked during evaluation";
    E0076 Error 76 CONSTANT_LIMIT "constant whose evaluation exceeded its time or memory limit";
    E0077 Error 77 CONSTANT_EFFECT "constant whose evaluation reached an external function or effect it may not use";
    E0078 Error 78 CONSTANT_OUT_OF_JS_RANGE "constant that exists on `js` and holds an `Int` outside the JS safe range";
    // Targets and foreign code (chapter 12, D-948).
    E0079 Error 79 EXTERNAL_INSIDE_FOREIGN_RESULT "native foreign result type that holds an external type below its top level";
    // Context keys (§10.11, D-1565, D-1578, D-1589).
    E0080 Error 80 KEY_OUTSIDE_CONSTANT "mention of `context::key` or `context::key_without_default` that is not the call that is a constant's whole initializer";
    E0081 Error 81 KEY_DEFAULT_NOT_STATIC "constant that holds a key whose default value holds a function, a `dyn` value or a handle";
    // Documentation (chapter 13).
    E0082 Error 82 INVALID_EXAMPLE_TAG "example in a doc comment whose tag has an unknown word or contradicts itself";
    // Contracts (§4.2.2, §4.3.5, D-2337, D-2340).
    E0083 Error 83 CONTRACT_NAMES_HIDDEN_ITEM "contract that names an item less visible than its function or type";
    E0084 Error 84 ENSURES_ON_NEVER "`ensures` clause on a function that returns `Never`";
    E0085 Error 85 CONTRACT_ON_MAIN "contract clause on `main`";
    // Capabilities (§7.8, D-2496, D-2507).
    E0086 Error 86 MISSING_CAPABILITY "name of a gated standard-library function in a package that does not declare its capability";
    E0087 Error 87 UNDECLARED_FOREIGN "foreign code in a package that does not declare `foreign`";
    // Grants (§13.4, D-2499, D-2514).
    E0088 Error 88 MISSING_GRANT "git package of the build whose capabilities the root package does not grant";
    // Contracts that reach foreign code (§11.9, D-2534, D-2557).
    E0089 Error 89 CONTRACT_REACHES_FOREIGN "contract that can reach a foreign function";
    // `cheby verify` (§13.14, D-2354, D-2350).
    E0090 Error 90 DISPROVED "obligation of `cheby verify` that the solver disproves";
    E0091 Error 91 NOT_PROVED "obligation of `cheby verify` that is not proved";
    E0092 Error 92 VERIFY_RULE "code that a verified module may not hold";
    E0093 Error 93 CANNOT_HOLD "contract that no call or no value can meet";
    E0094 Error 94 STILL_PROVED "proved function whose contract also holds of a changed body";
    // Warnings.
    W0001 Warning 1 TUPLE_SHAPE "tuple type that hides meaning";
    W0002 Warning 2 UNUSED_BINDING "unused local binding or parameter";
    W0003 Warning 3 UNUSED_IMPORT "unused import";
    W0004 Warning 4 UNUSED_PRIVATE_ITEM "unused `priv` item";
    W0005 Warning 5 UNUSED_PACKAGE_ITEM "package-visible item that nothing in the package uses";
    W0006 Warning 6 DISCARDED_RESULT "`Result` discarded in statement position";
    W0007 Warning 7 HIDDEN_PRELUDE_NAME "local declaration or import that hides a prelude name";
    W0008 Warning 8 IRREFUTABLE_LET_ASSERT "`let assert` or `let guard` with an irrefutable pattern";
    W0009 Warning 9 TODO "`todo` in compiled code";
    W0010 Warning 10 UNREACHABLE_ARM "`case` arm that can never match";
    W0011 Warning 11 FUNCTION_EQUALITY "`==` or `!=` on a type statically known to contain a function or handle";
    W0012 Warning 12 DEPRECATED "use of a `@deprecated` item";
    W0013 Warning 13 NEGATIVE_COUNT "negative integer literal passed as a standard-library count argument";
    W0014 Warning 14 IMPORT_ORDER "imports that are not in `cheby fmt`'s blocks and order";
    W0015 Warning 15 NESTED_CALLS "function calls nested more than three deep";
    W0016 Warning 16 UNUSED_CAPABILITY "declared capability that the package never uses";
    W0017 Warning 17 WIDE_GRANT "grant of a capability that its package does not declare";
    W0018 Warning 18 UNUSED_GRANT "grant for a URL that no package of the build comes from";
    W0019 Warning 19 STALE_PROOFS "line of `cheby.proofs` that does not hold for the code";
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    #[test]
    fn spellings_match_the_numbers() {
        for &(spelling, code) in SPELLINGS {
            assert_eq!(code.to_string(), spelling);
            assert_eq!(Code::parse(spelling), Some(code));
        }
    }

    // @decisions: D-419
    #[test]
    fn codes_are_consecutive_from_one() {
        for severity in [Severity::Error, Severity::Warning] {
            let numbers: Vec<u16> = ALL
                .iter()
                .filter(|info| info.code.severity() == severity)
                .map(|info| info.code.number())
                .collect();
            let expected: Vec<u16> = (1..).take(numbers.len()).collect();
            assert_eq!(numbers, expected, "{severity:?} codes");
        }
        let mut sorted = ALL.to_vec();
        sorted.sort_by_key(|info| info.code);
        assert_eq!(sorted, ALL, "ALL is in code order");
    }

    #[test]
    fn parses_only_well_formed_codes() {
        for bad in [
            "", "E", "E1", "E00001", "e0001", "X0001", "E0000", "E00a1", "E 001",
        ] {
            assert_eq!(Code::parse(bad), None, "{bad:?}");
        }
        assert_eq!(
            Code::parse("W0042").map(|c| c.to_string()).as_deref(),
            Some("W0042")
        );
    }

    /// Each explanation starts with its code, and its heading is the
    /// code's summary (D-420; E0081's, D-1600).
    #[test]
    fn explanations_name_their_code() {
        for info in ALL {
            let heading = format!("# {}: ", info.code);
            assert!(
                info.explanation.starts_with(&heading),
                "docs/diagnostics/{}.md must start with `{heading}`",
                info.code
            );
            assert_eq!(
                info.explanation.lines().next(),
                Some(format!("{heading}{}", info.summary).as_str()),
                "docs/diagnostics/{}.md's heading is its summary",
                info.code
            );
            assert_eq!(explanation(info.code), Some(info.explanation));
        }
        assert_eq!(lookup(Code::new(Severity::Error, 9999)), None);
    }

    /// The files in `docs/diagnostics/` and the registered codes are the
    /// same set (D-420).
    // @decisions: D-420
    #[test]
    fn every_explanation_file_has_a_code() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/diagnostics");
        let files: BTreeSet<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "README.md")
            .collect();
        let codes: BTreeSet<String> = ALL.iter().map(|info| format!("{}.md", info.code)).collect();
        assert_eq!(files, codes);
    }
}
