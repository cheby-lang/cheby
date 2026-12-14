//! The std functions whose tail calls keep their caller's frame (D-861).
//!
//! A tail call from a function outside package `std` to one of these
//! functions is lowered as a call followed by a return, so the caller's
//! frame stays on the stack while the function runs, and a report that
//! walks the stack from the fiber's published wait frame can name the
//! caller's call (D-856). None of them calls a function value on the
//! calling fiber (D-1059), so the change adds at most one frame per such
//! call and no loop can grow the stack through it. `selector::select` is
//! not here: it calls the chosen arm's function in tail position, and
//! select-driven loops rely on that.
//!
//! The table holds three kinds of function, each one that calls no
//! function value on the calling fiber:
//!
//! - the waits of D-861 and D-1059: every public std function that can
//!   wait on a channel, a fiber, a scope or a timer, such as
//!   `channel::to_list` and `channel::send_all` (D-1100), `time::sleep`
//!   and `time::sleep_until` (D-1057, D-1058) and `fiber::yield_now`
//!   (D-1102), so that a deadlock line names the user's call;
//! - every public std function whose kernel checks a handle (D-2055), such
//!   as `channel::receive_now`, `fiber::cancel`, `fiber::spawn` and
//!   `spawn_with_stack` on a `Scope`, `selector::receive` and `after` on a
//!   `Selector`, the operations of `std::file` on a `File`, of
//!   `std::process` on a `Child`, `Reader` or `Writer`, of `std::net` on a
//!   `Listener` or `Connection`, and of `std::digest` on a `Hasher`, so that
//!   the handle panic is located at the user's call (D-2032, D-2076,
//!   D-2194);
//! - the std functions that are decision points of a case, check no handle
//!   and are no wait of the first kind (D-2043): `fiber::spawn_detached`,
//!   the prints and debug writes of `std::io`, its other writes and reads
//!   of the standard streams and of files, the path operations of
//!   `std::file`, and `net::listen` and `net::connect` (D-2218), so that
//!   a world line names the user's call (D-2029, D-2081).
//!
//! Socket waits are not of the first kind. Outside a case the operating
//! system ends them and they never appear in a report (D-984, D-1059). Inside a
//! case the simulated network's waits do (D-2223): a deadlock line of
//! `net::accept`, `net::connect`, `net::read_bytes`, `net::write_bytes`
//! or `net::shutdown_write` names the user's call because each of these is
//! in the table as a handle check or, `connect`, as a decision point
//! (D-2218).
//!
//! The clock reads of `std::time` (`now`, `monotonic`, `elapsed`,
//! `until`, `now_on` and `monotonic_on`) and the calls of `std::log`
//! are decision points too, but each can call a function value on the
//! calling fiber: a clock read the function of a clock that the code
//! provides (`time::custom_clock`), a log call that of a logger it provides
//! (`log::custom_logger`) and the clock's. They keep their caller's frame
//! all the same, as the named exception [`FRAME_KEEPING_EXCEPTIONS`]
//! (D-2083): only a provided clock or logger that reads the clock or logs
//! again in tail position, in a loop, could grow the stack through them,
//! one frame per round, and such a loop is a misuse already. A log call is
//! listed by its `_at` function, which `@std_call_site` puts in place of
//! the public one, so it is what the lowering sees (D-1628). The same
//! exception holds `process::run` and `process::output` (D-2089): they
//! call function values on the calling fiber through `fiber::scope`, but
//! only std's own closures, so D-861's argument holds, and a world line or
//! a `(spawned at …)` place inside one names the user's call also when it
//! is in tail position (D-2085). So does `log::capture` (D-2093): it
//! calls the function value it is given, but never in tail position, so
//! keeping the caller's frame adds one frame per call and cannot make a
//! loop's stack grow; its own end mark and reads of the records are
//! decision points that a world line names `log::capture`. So do the
//! client functions of `std::http`, `get`, `head`, `post`, `put`,
//! `patch`, `delete`, `options` and `send` (D-2235): they take no function
//! value, and the only ones they call on the calling fiber are std's own
//! closures, so D-861's argument
//! holds, and a world line or a deadlock line of the network inside one
//! names the user's call also when it is in tail position. `http::serve`
//! and `http::serve_on` are in neither table: their accept loop's lines and
//! the spawn place of their connection fibers follow D-1059.
//!
//! The spawns of `std::fiber` and the arm builders `selector::receive` and
//! `selector::after` take a function value, but only hand it on: a spawn
//! starts a fiber that calls it, and an arm builder stores it for a later
//! `select`. Neither runs it on the calling fiber, so D-861's argument
//! holds for them too: the criterion is D-1059's (D-2087).
//!
//! The release inliner never copies a wait of the first kind ([`WAITS`],
//! D-1770). It may copy every other function of the table and of the
//! exception whose body is Cheby, such as `channel::receive_now` or
//! `io::write_stdout`; an `@external` one, such as `io::println`, stays a
//! call by the inliner's wrapper rule (D-2099). Into a function outside
//! `std`, each call copied from the body takes the inlined call's location
//! (`crate::inline::CopiedLocs::AtCall`), so the report names the user's
//! call as it does when the frame is kept. The tail call of such a
//! function that is not inlined is still a call and a return. No function
//! of `std::net` is ever copied, though none is in [`WAITS`]: each names
//! its kernel, which is `priv`, and a body that names a `priv` item is
//! not exported for inlining into another module (D-953, `names_hidden`
//! in [`crate::export`]). So D-2099's copied location never applies to a
//! wait of the simulated network inside a function of `std::net`: a
//! deadlock line of D-2223 names the user's call because the function
//! keeps its caller's frame (D-2218), also when the user's own function
//! that makes the call was copied, whose copied call keeps its location.
//!
//! A test reads each module's source and checks that the function exists,
//! calls no function value on the calling fiber, and reaches an
//! `@std_context` kernel. Another checks that every public function of the
//! modules with such kernels that passes the same check is in the table or
//! in the test's list of functions left out, each with its reason. A third
//! lists the exceptions apart: each exists, fails the check, so that it
//! cannot belong to the table, and is a clock read, the `_at` function
//! of a public log function, `log::capture`, `process::run` or
//! `process::output`, or a client function of `std::http`. The reverse is
//! checked too: every public log function has its `_at` among the
//! exceptions, and every public function of `std::http` that returns a
//! response is one, while `serve` and `serve_on` are not.

/// `(module, function)`, sorted by module and function.
pub const FRAME_KEEPING: &[(&str, &str)] = &[
    ("std::channel", "receive"),
    ("std::channel", "receive_now"),
    ("std::channel", "send"),
    ("std::channel", "send_all"),
    ("std::channel", "send_now"),
    ("std::channel", "to_list"),
    ("std::digest", "finish"),
    ("std::digest", "update"),
    ("std::fiber", "cancel"),
    ("std::fiber", "join"),
    ("std::fiber", "spawn"),
    ("std::fiber", "spawn_detached"),
    ("std::fiber", "spawn_with_stack"),
    ("std::fiber", "yield_now"),
    ("std::file", "append"),
    ("std::file", "close"),
    ("std::file", "create"),
    ("std::file", "create_dir"),
    ("std::file", "create_dir_all"),
    ("std::file", "create_new"),
    ("std::file", "info"),
    ("std::file", "list_dir"),
    ("std::file", "open"),
    ("std::file", "read_bytes"),
    ("std::file", "read_line"),
    ("std::file", "remove_dir"),
    ("std::file", "remove_dir_all"),
    ("std::file", "remove_file"),
    ("std::file", "rename"),
    ("std::file", "write"),
    ("std::file", "write_bytes"),
    ("std::file", "write_line"),
    ("std::io", "debug"),
    ("std::io", "debug_as"),
    ("std::io", "eprint"),
    ("std::io", "eprintln"),
    ("std::io", "print"),
    ("std::io", "println"),
    ("std::io", "read_file"),
    ("std::io", "read_file_bytes"),
    ("std::io", "read_line"),
    ("std::io", "write_file"),
    ("std::io", "write_file_bytes"),
    ("std::io", "write_stderr"),
    ("std::io", "write_stdout"),
    ("std::net", "accept"),
    ("std::net", "close"),
    ("std::net", "close_listener"),
    ("std::net", "connect"),
    ("std::net", "listen"),
    ("std::net", "local_port"),
    ("std::net", "read_bytes"),
    ("std::net", "shutdown_write"),
    ("std::net", "write_bytes"),
    ("std::process", "close"),
    ("std::process", "interrupt"),
    ("std::process", "kill"),
    ("std::process", "read_bytes"),
    ("std::process", "read_line"),
    ("std::process", "stderr"),
    ("std::process", "stdin"),
    ("std::process", "stdout"),
    ("std::process", "terminate"),
    ("std::process", "wait"),
    ("std::process", "write"),
    ("std::process", "write_bytes"),
    ("std::process", "write_line"),
    ("std::selector", "after"),
    ("std::selector", "receive"),
    ("std::time", "sleep"),
    ("std::time", "sleep_until"),
];

/// The std functions that keep their caller's frame although they can call
/// a function value on the calling fiber (D-2083): the clock reads of
/// `std::time`, the log functions of `std::log`, each of these by the
/// `_at` function that the compiler calls in its place (D-1628),
/// `process::run` and `process::output`, which call only std's own
/// closures (D-2089), and `log::capture`, which calls its body but never
/// in tail position (D-2093), and the client functions of `std::http`,
/// which call only std's own closures (D-2235), so that a world line at a
/// decision point inside one names the user's call.
/// `(module, function)`, sorted by module and function.
pub const FRAME_KEEPING_EXCEPTIONS: &[(&str, &str)] = &[
    ("std::http", "delete"),
    ("std::http", "get"),
    ("std::http", "head"),
    ("std::http", "options"),
    ("std::http", "patch"),
    ("std::http", "post"),
    ("std::http", "put"),
    ("std::http", "send"),
    ("std::log", "capture"),
    ("std::log", "debug_at"),
    ("std::log", "debug_lazy_at"),
    ("std::log", "debug_with_at"),
    ("std::log", "debug_with_lazy_at"),
    ("std::log", "error_at"),
    ("std::log", "error_lazy_at"),
    ("std::log", "error_with_at"),
    ("std::log", "error_with_lazy_at"),
    ("std::log", "info_at"),
    ("std::log", "info_lazy_at"),
    ("std::log", "info_with_at"),
    ("std::log", "info_with_lazy_at"),
    ("std::log", "warn_at"),
    ("std::log", "warn_lazy_at"),
    ("std::log", "warn_with_at"),
    ("std::log", "warn_with_lazy_at"),
    ("std::process", "output"),
    ("std::process", "run"),
    ("std::time", "elapsed"),
    ("std::time", "monotonic"),
    ("std::time", "monotonic_on"),
    ("std::time", "now"),
    ("std::time", "now_on"),
    ("std::time", "until"),
];

/// The waits of D-861 and D-1059 in [`FRAME_KEEPING`]: the public std
/// functions that can wait on a channel, a fiber, a scope or a timer. The
/// release inliner never copies one (D-1770); the table's other functions
/// it may inline, giving their copied calls the user's call as their
/// location (D-2099). `(module, function)`, sorted by module and function.
pub const WAITS: &[(&str, &str)] = &[
    ("std::channel", "receive"),
    ("std::channel", "send"),
    ("std::channel", "send_all"),
    ("std::channel", "to_list"),
    ("std::fiber", "join"),
    ("std::fiber", "yield_now"),
    ("std::time", "sleep"),
    ("std::time", "sleep_until"),
];

/// Whether `module::function` is one of [`WAITS`], which the release
/// inliner never copies (D-1770, D-2099).
#[must_use]
pub fn is_wait(module: &str, function: &str) -> bool {
    WAITS
        .binary_search_by(|&(m, f)| (m, f).cmp(&(module, function)))
        .is_ok()
}

/// Whether `module::function` (as `std::channel` and `receive`) is one
/// of [`FRAME_KEEPING`] or [`FRAME_KEEPING_EXCEPTIONS`].
#[must_use]
pub fn keeps_frame(module: &str, function: &str) -> bool {
    let listed = |table: &[(&str, &str)]| {
        table
            .binary_search_by(|&(m, f)| (m, f).cmp(&(module, function)))
            .is_ok()
    };
    listed(FRAME_KEEPING) || listed(FRAME_KEEPING_EXCEPTIONS)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// The `@std_context` kernels that take a function value and never call
    /// it on the calling fiber: a spawn starts a fiber whose base frame calls
    /// it (D-692), and an arm builder stores it in the selector for a later
    /// `select` (D-205). A function that hands a function value on may pass
    /// it only to these.
    const HANDS_OFF_KERNELS: &[(&str, &str)] = &[
        ("std::fiber", "sys_spawn"),
        ("std::fiber", "sys_spawn_detached"),
        ("std::fiber", "sys_spawn_with_stack"),
        ("std::selector", "sys_add_after"),
        ("std::selector", "sys_add_receive"),
    ];

    /// The std modules that declare kernels that wait, decide or check a
    /// handle, and `std::log`, whose calls reach such kernels.
    const KERNEL_MODULES: &[&str] = &[
        "std::channel",
        "std::fiber",
        "std::file",
        "std::io",
        "std::log",
        "std::net",
        "std::process",
        "std::selector",
        "std::time",
        "std::time::instant",
    ];

    /// The public functions of [`KERNEL_MODULES`] that pass the check and
    /// reach an `@std_context` kernel but are not in the table, each with
    /// its reason. A new function of that kind must go into the table or
    /// here.
    const LEFT_OUT: &[(&str, &str, &str)] = &[
        (
            "std::channel",
            "new",
            "makes a channel: neither waits, decides nor checks a handle (D-2043)",
        ),
        (
            "std::fiber",
            "raise",
            "panics on the calling fiber: neither waits, decides nor checks a handle",
        ),
        (
            "std::process",
            "exit",
            "ends the program or the case (D-2056): neither waits, decides nor checks a handle",
        ),
        (
            "std::selector",
            "new",
            "makes a selector: neither waits, decides nor checks a handle (D-2043)",
        ),
    ];

    /// A std module's source, read once.
    struct Module {
        lines: Vec<String>,
        /// The `@external(native, …)` functions it declares.
        natives: BTreeMap<String, Native>,
        /// Its imports of std, by the name the module uses: `io` for
        /// `import std::io`, `maps` for `import std::map as maps`.
        imports: BTreeMap<String, String>,
    }

    /// A native kernel's declaration.
    #[derive(Clone, Copy)]
    struct Native {
        /// It is `@std_context`.
        context: bool,
        /// It takes a function value.
        takes_fn: bool,
    }

    /// The modules of `std` read so far, by path (`std::time::instant`).
    #[derive(Default)]
    struct Std {
        modules: BTreeMap<String, Module>,
    }

    impl Std {
        fn module(&mut self, path: &str) -> &Module {
            self.modules.entry(path.to_owned()).or_insert_with(|| {
                let file = path.strip_prefix("std::").unwrap().replace("::", "/");
                let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
                let text = std::fs::read_to_string(dir.join(format!("{file}.cheby")))
                    .unwrap_or_else(|e| panic!("{path}: {e}"));
                Module::new(&text)
            })
        }
    }

    impl Module {
        fn new(text: &str) -> Self {
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            Self {
                natives: natives(&lines),
                imports: imports(&lines),
                lines,
            }
        }

        /// The line at which the module declares the top-level function
        /// `function`, `pub`, `priv` or neither.
        fn find_fn(&self, function: &str) -> Option<usize> {
            self.lines.iter().position(|l| {
                let rest = strip_visibility(l);
                rest.starts_with(&format!("fn {function}("))
                    || rest.starts_with(&format!("fn {function}<"))
            })
        }

        /// The lines of the module's `pub fn` declarations.
        fn pub_fns(&self) -> Vec<usize> {
            (0..self.lines.len())
                .filter(|&at| self.lines[at].starts_with("pub fn "))
                .collect()
        }
    }

    /// `line` without a leading `pub ` or `priv `.
    fn strip_visibility(line: &str) -> &str {
        line.strip_prefix("pub ")
            .or_else(|| line.strip_prefix("priv "))
            .unwrap_or(line)
    }

    /// The name of the function declared by `line`, if it declares one.
    fn fn_name(line: &str) -> Option<String> {
        let rest = strip_visibility(line).strip_prefix("fn ")?;
        Some(
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect(),
        )
    }

    /// The head of the function declared at line `at`, up to the end of
    /// the line that closes its parameter list, and the index of that line.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a test's scan of std's source: depths and indices stay far from overflow"
    )]
    fn head(lines: &[String], at: usize) -> (String, usize) {
        let mut text = String::new();
        let mut depth = 0_i32;
        let mut opened = false;
        for (i, line) in lines.iter().enumerate().skip(at) {
            if i > at {
                text.push('\n');
            }
            text.push_str(line);
            for c in line.chars() {
                match c {
                    '(' => {
                        depth += 1;
                        opened = true;
                    }
                    ')' => depth -= 1,
                    _ => {}
                }
            }
            if opened && depth == 0 {
                return (text, i);
            }
        }
        panic!("the head at line {at} does not end: {text}")
    }

    /// The generic parameters of `head` (the text between the name and the
    /// parameter list) and its parameters, each as `(name, type)`.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::string_slice,
        reason = "a test's scan of std's source: depths and indices stay far from overflow, and \
                  every slice ends at an ASCII character it found"
    )]
    fn signature(head: &str) -> (String, Vec<(String, String)>) {
        let open = head.find('(').unwrap();
        let generics = head[..open].to_owned();
        let mut depth = 0_i32;
        let mut params = Vec::new();
        let mut current = String::new();
        for c in head[open + 1..].chars() {
            match c {
                '(' | '<' | '[' | '{' => depth += 1,
                ')' if depth == 0 => break,
                ')' | '>' | ']' | '}' => {
                    // `->` is no closing bracket.
                    if !(c == '>' && current.ends_with('-')) {
                        depth -= 1;
                    }
                }
                ',' if depth == 0 => {
                    params.push(std::mem::take(&mut current));
                    continue;
                }
                _ => {}
            }
            current.push(c);
        }
        params.push(current);
        let params = params
            .iter()
            .filter_map(|p| {
                let (name, ty) = p.split_once(':')?;
                Some((name.trim().to_owned(), ty.trim().to_owned()))
            })
            .collect();
        (generics, params)
    }

    /// Whether `ty` is or holds a function type.
    fn holds_fn(ty: &str) -> bool {
        ty.contains("fn(")
    }

    /// The `@external(native, …)` functions declared in `lines`.
    fn natives(lines: &[String]) -> BTreeMap<String, Native> {
        let mut out = BTreeMap::new();
        for (at, line) in lines.iter().enumerate() {
            let Some(name) = fn_name(line) else {
                continue;
            };
            let attributes: Vec<&String> = lines[..at]
                .iter()
                .rev()
                .take_while(|l| l.starts_with('@'))
                .collect();
            if attributes
                .iter()
                .any(|l| l.starts_with("@external(native,"))
            {
                let (_, params) = signature(&head(lines, at).0);
                out.insert(
                    name,
                    Native {
                        context: attributes.iter().any(|l| *l == "@std_context"),
                        takes_fn: params.iter().any(|(_, ty)| holds_fn(ty)),
                    },
                );
            }
        }
        out
    }

    /// The imports of std in `lines`, by the name the module uses.
    fn imports(lines: &[String]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for line in lines {
            let Some(rest) = line.strip_prefix("import ") else {
                continue;
            };
            if !rest.starts_with("std::") {
                continue;
            }
            let (path, name) = match rest.split_once(" as ") {
                Some((path, name)) => (path, name.to_owned()),
                None => (rest, rest.rsplit("::").next().unwrap().to_owned()),
            };
            out.insert(name, path.to_owned());
        }
        out
    }

    /// `body` without its comments and without the text of its string
    /// literals, but with the code of their interpolations, so that each
    /// `(` left is code.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a test's scan of std's source: depths and indices stay far from overflow"
    )]
    fn code_of(body: &str) -> String {
        let mut out = String::new();
        let mut chars = body.chars().peekable();
        // In a string, the depth of the interpolation braces; outside, None.
        let mut string: Option<u32> = None;
        while let Some(c) = chars.next() {
            match string {
                None => match c {
                    '/' if chars.peek() == Some(&'/') => {
                        for c in chars.by_ref() {
                            if c == '\n' {
                                out.push('\n');
                                break;
                            }
                        }
                    }
                    '"' => {
                        string = Some(0);
                        out.push(' ');
                    }
                    _ => out.push(c),
                },
                Some(0) => match c {
                    '\\' => {
                        chars.next();
                    }
                    '"' => {
                        string = None;
                        out.push(' ');
                    }
                    '{' => {
                        string = Some(1);
                        out.push(' ');
                    }
                    '\n' => out.push('\n'),
                    _ => {}
                },
                Some(depth) => {
                    match c {
                        '{' => string = Some(depth + 1),
                        '}' if depth == 1 => {
                            string = Some(0);
                            out.push(' ');
                            continue;
                        }
                        '}' => string = Some(depth - 1),
                        _ => {}
                    }
                    out.push(c);
                }
            }
        }
        out
    }

    /// `code` with each closure literal `fn(…) … { … }` replaced by `_`,
    /// and whether it had one. A closure's body runs only when something
    /// calls the closure, which the check of its callee covers.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a test's scan of std's source: depths and indices stay far from overflow"
    )]
    fn without_closures(code: &str) -> (String, bool) {
        let chars: Vec<char> = code.chars().collect();
        let mut out = String::new();
        let mut found = false;
        let mut i = 0;
        while i < chars.len() {
            let starts = chars[i..].starts_with(&['f', 'n', '('])
                && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'));
            if !starts {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            found = true;
            // The parameters, then the return type up to the body's brace.
            let mut j = i + 2;
            let mut depth = 0_i32;
            loop {
                match chars[j] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                j += 1;
                if depth == 0 {
                    break;
                }
            }
            while chars[j] != '{' {
                j += 1;
            }
            let mut depth = 0_i32;
            loop {
                match chars[j] {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    '\n' => out.push('\n'),
                    _ => {}
                }
                j += 1;
                if depth == 0 {
                    break;
                }
            }
            out.push('_');
            i = j;
        }
        (out, found)
    }

    /// The path before each `(` of `line`, `::` kept: a callee, a
    /// constructor, or the empty name of a tuple or a grouping. Refuses a
    /// call of a computed value (`f()()`, `r.f()`) and a pipe stage that
    /// is a bare name (`x |> f`), whose call the scan would not see.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::string_slice,
        reason = "a test's scan of std's source: depths and indices stay far from overflow, and \
                  every slice ends at an ASCII character it found"
    )]
    fn callees(line: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let mut rest = line;
        while let Some((before, after)) = rest.split_once('(') {
            let callee: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            let prefix = &before[..before.len() - callee.len()];
            if callee.is_empty() && prefix.ends_with([')', ']', '}']) {
                return Err(format!("calls a computed value: {line}"));
            }
            if prefix.ends_with('.') {
                return Err(format!("calls a field: {line}"));
            }
            out.push(callee);
            rest = after;
        }
        let mut stages = line.split("|>").skip(1);
        if stages.any(|stage| {
            let stage = stage.trim_start();
            let name_len = stage
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .unwrap_or(stage.len());
            name_len > 0 && !stage[name_len..].starts_with('(')
        }) {
            return Err(format!("has a pipe stage that is a bare name: {line}"));
        }
        Ok(out)
    }

    /// Checks that the function declared at line `at` of module `module`
    /// calls no function value on the calling fiber: it has no bounded type
    /// parameter (a dictionary call counts as a function value, D-1059),
    /// never calls a function value it takes, hands function values and
    /// closures only to [`HANDS_OFF_KERNELS`] and to std functions that
    /// pass the same check, and calls only native wrappers, constructors,
    /// itself and such std functions, which `checked` collects, as
    /// `module::function`. A native wrapper itself has no body. Returns
    /// whether it is or reaches an `@std_context` kernel, or why it fails.
    fn check_calls(
        std: &mut Std,
        module: &str,
        at: usize,
        checked: &mut Vec<String>,
    ) -> Result<bool, String> {
        let m = std.module(module);
        let (head, end) = head(&m.lines, at);
        let name = fn_name(&head).unwrap();
        let key = format!("{module}::{name}");
        if checked.contains(&key) {
            return Ok(false);
        }
        checked.push(key.clone());
        let (generics, params) = signature(&head);
        if generics.contains(':') {
            return Err(format!("{key} has a bounded type parameter: {head}"));
        }
        let fn_params: Vec<&String> = params
            .iter()
            .filter(|(_, ty)| holds_fn(ty))
            .map(|(name, _)| name)
            .collect();
        if let Some(native) = m.natives.get(&name) {
            if head.ends_with('{') {
                return Err(format!("{key} is a native wrapper with a body"));
            }
            return Ok(native.context);
        }
        if !head.ends_with('{') {
            return Err(format!("{key} has no body"));
        }
        let body: Vec<String> = m
            .lines
            .iter()
            .skip(end)
            .skip(1)
            .take_while(|l| *l != "}")
            .cloned()
            .collect();
        let (code, closures) = without_closures(&code_of(&body.join("\n")));
        let hands_on = closures || !fn_params.is_empty();
        let mut context = false;
        for line in code.lines() {
            for callee in callees(line).map_err(|e| format!("{key} {e}"))? {
                if fn_params.contains(&&callee) {
                    return Err(format!("{key} calls its function value `{callee}`: {line}"));
                }
                let (target, function) = match callee.rsplit_once("::") {
                    Some((name, function)) => {
                        let m = std.module(module);
                        let target = m.imports.get(name).cloned().ok_or_else(|| {
                            format!("{key} calls `{callee}`, not a function of std: {line}")
                        })?;
                        (target, function.to_owned())
                    }
                    None => (module.to_owned(), callee.clone()),
                };
                let constructor = function.starts_with(|c: char| c.is_ascii_uppercase());
                if function.is_empty() || constructor {
                    continue;
                }
                let native = std.module(&target).natives.get(&function).copied();
                if hands_on
                    && native.is_some_and(|n| n.takes_fn)
                    && !HANDS_OFF_KERNELS.contains(&(target.as_str(), function.as_str()))
                {
                    return Err(format!(
                        "{key} hands a function value to `{callee}`, which may call it: {line}"
                    ));
                }
                let helper = std.module(&target).find_fn(&function).ok_or_else(|| {
                    format!(
                        "{key} calls `{callee}`, not a native wrapper or a function of std: \
                         {line}"
                    )
                })?;
                context |= check_calls(std, &target, helper, checked)?;
            }
        }
        Ok(context)
    }

    /// The line of `pub fn function` in `module`.
    fn pub_fn(std: &mut Std, module: &str, function: &str) -> usize {
        std.module(module)
            .lines
            .iter()
            .position(|l| {
                l.starts_with(&format!("pub fn {function}("))
                    || l.starts_with(&format!("pub fn {function}<"))
            })
            .unwrap_or_else(|| panic!("{module}::{function} is not a pub fn"))
    }

    /// The table is sorted without duplicates, and each entry is a `pub`
    /// function of its std module that passes [`check_calls`] and reaches
    /// an `@std_context` kernel: the kernels that wait, decide or check a
    /// handle are all `@std_context`, since each needs the running fiber.
    #[test]
    fn the_entries_exist_in_std_and_call_no_function_value() {
        assert!(
            FRAME_KEEPING.windows(2).all(|w| w[0] < w[1]),
            "{FRAME_KEEPING:?}"
        );
        let mut std = Std::default();
        for &(module, function) in FRAME_KEEPING {
            let at = pub_fn(&mut std, module, function);
            let reaches = check_calls(&mut std, module, at, &mut Vec::new())
                .unwrap_or_else(|e| panic!("{e}"));
            assert!(
                reaches,
                "{module}::{function} reaches no @std_context kernel"
            );
            assert!(keeps_frame(module, function));
        }
        assert!(!keeps_frame("std::selector", "select"));
        assert!(!keeps_frame("std::fiber", "scope"));
        assert!(!keeps_frame("app", "receive"));
        // The sleeps keep their caller's frame (D-1059); a clock reading
        // can call a provided clock's function, and keeps it as a named
        // exception (D-2083), which this table does not hold.
        assert!(keeps_frame("std::time", "sleep"));
        assert!(keeps_frame("std::time", "sleep_until"));
        assert!(!FRAME_KEEPING.contains(&("std::time", "now")));
        assert!(keeps_frame("std::time", "now"));
        // A handle check (D-2076) and a print (D-2081).
        assert!(keeps_frame("std::channel", "receive_now"));
        assert!(keeps_frame("std::io", "println"));
        // A spawn and an arm builder hand their function on (D-1059).
        assert!(keeps_frame("std::fiber", "spawn"));
        assert!(keeps_frame("std::selector", "receive"));
        // Making a channel or a standard stream's handle is no wait, no
        // decision point of a case and no handle check (D-2043).
        assert!(!keeps_frame("std::channel", "new"));
        assert!(!keeps_frame("std::file", "stdin"));
        // Making a socket is a decision point of a case (D-2218).
        assert!(keeps_frame("std::net", "listen"));
        assert!(keeps_frame("std::net", "connect"));
        // The client of `std::http` keeps the frame as an exception, and
        // the server does not (D-2235).
        assert!(!FRAME_KEEPING.contains(&("std::http", "get")));
        assert!(keeps_frame("std::http", "get"));
        assert!(keeps_frame("std::http", "send"));
        assert!(!keeps_frame("std::http", "serve"));
        assert!(!keeps_frame("std::http", "serve_on"));
    }

    /// D-1770, D-2099: the waits that are never inlined are sorted, each
    /// is in the table, and every other function of the table in the
    /// modules of fibers, channels, selectors and timers is listed here as
    /// one that never waits, so a new wait of D-1059 added to the table
    /// alone fails this test instead of being inlined.
    #[test]
    fn the_waits_are_in_the_table_and_the_rest_may_be_inlined() {
        const NEVER_WAIT: &[(&str, &str)] = &[
            ("std::channel", "receive_now"),
            ("std::channel", "send_now"),
            ("std::fiber", "cancel"),
            ("std::fiber", "spawn"),
            ("std::fiber", "spawn_detached"),
            ("std::fiber", "spawn_with_stack"),
            ("std::selector", "after"),
            ("std::selector", "receive"),
        ];
        assert!(WAITS.windows(2).all(|w| w[0] < w[1]), "WAITS is not sorted");
        for &(module, function) in WAITS {
            assert!(
                FRAME_KEEPING.contains(&(module, function)),
                "{module}::{function} is no frame-keeping function"
            );
            assert!(is_wait(module, function));
        }
        let modules = ["std::channel", "std::fiber", "std::selector", "std::time"];
        for &(module, function) in FRAME_KEEPING {
            if !modules.contains(&module) {
                continue;
            }
            let wait = is_wait(module, function);
            let never = NEVER_WAIT.contains(&(module, function));
            assert!(
                wait != never,
                "{module}::{function} must be in exactly one of WAITS and NEVER_WAIT"
            );
        }
        for &(module, function) in NEVER_WAIT {
            assert!(
                FRAME_KEEPING.contains(&(module, function)),
                "{module}::{function}"
            );
        }
        assert!(!is_wait("std::io", "write_stdout"));
        assert!(!is_wait("std::time", "now"));
        assert!(!is_wait("app", "receive"));
    }

    /// Every public function of [`KERNEL_MODULES`] that passes
    /// [`check_calls`] and reaches an `@std_context` kernel is in the table
    /// or in [`LEFT_OUT`], and each of [`LEFT_OUT`] is such a function, so
    /// a new one cannot be missed by accident (D-1059, D-2087).
    #[test]
    fn every_function_that_passes_the_check_is_in_the_table_or_left_out() {
        assert!(
            LEFT_OUT
                .windows(2)
                .all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1))
        );
        let mut std = Std::default();
        let mut missing = Vec::new();
        for &module in KERNEL_MODULES {
            for at in std.module(module).pub_fns() {
                let function = fn_name(&std.module(module).lines[at]).unwrap();
                let passes = check_calls(&mut std, module, at, &mut Vec::new()) == Ok(true);
                let left_out = LEFT_OUT
                    .iter()
                    .any(|&(m, f, _)| (m, f) == (module, function.as_str()));
                assert!(
                    !(left_out && keeps_frame(module, &function)),
                    "{module}::{function} is both in the table and left out"
                );
                if left_out {
                    assert!(
                        passes,
                        "{module}::{function} is left out but fails the check"
                    );
                } else if passes && !keeps_frame(module, &function) {
                    missing.push(format!("{module}::{function}"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "neither in the table nor left out: {missing:?}"
        );
    }

    /// Checks that the type `name` declared in `lines` holds no function
    /// value: no field or variant of it, nor of a type of the same module
    /// that it names, has a function type. Types of other modules
    /// (`secret::Secret`, `bytes::Bytes`, `file::File`) are not looked
    /// into.
    fn holds_no_function_value(
        lines: &[String],
        name: &str,
        seen: &mut Vec<String>,
    ) -> Result<(), String> {
        if seen.iter().any(|s| s == name) {
            return Ok(());
        }
        seen.push(name.to_owned());
        let Some(at) = lines.iter().position(|l| {
            let declared = strip_visibility(l);
            declared.strip_prefix("exposed ").unwrap_or(declared) == format!("type {name} {{")
        }) else {
            return Ok(());
        };
        let body: Vec<&String> = lines
            .iter()
            .skip(at.saturating_add(1))
            .take_while(|l| *l != "}")
            .collect();
        for line in body {
            if holds_fn(line) {
                return Err(format!("type {name} holds a function value: {line}"));
            }
            for word in line.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                if word.starts_with(|c: char| c.is_ascii_uppercase()) {
                    holds_no_function_value(lines, word, seen)?;
                }
            }
        }
        Ok(())
    }

    /// The scan of a type finds a function value in a field, also through
    /// a type of the same module that a variant names.
    #[test]
    fn a_type_that_holds_a_function_value_is_found() {
        let lines: Vec<String> = "pub type Command {
  program: String,
  input: Input,
}

type Input {
  DefaultInput,
  Hook(fn(Int) -> Int),
}
"
        .lines()
        .map(str::to_owned)
        .collect();
        let found = holds_no_function_value(&lines, "Command", &mut Vec::new());
        assert!(
            found
                .as_ref()
                .is_err_and(|e| e.contains("type Input holds")),
            "{found:?}"
        );
        let plain: Vec<String> = lines[..4].to_vec();
        assert_eq!(
            holds_no_function_value(&plain, "Command", &mut Vec::new()),
            Ok(())
        );
    }

    /// The checks of an exception of `std::http` declared at line `at`
    /// (D-2235): a public client function that takes only a `Method`, text
    /// and a list of headers, and `Method` holds no function value.
    fn check_http_client(lines: &[String], at: usize, function: &str) {
        assert!(
            matches!(
                function,
                "delete" | "get" | "head" | "options" | "patch" | "post" | "put" | "send"
            ),
            "std::http::{function}"
        );
        assert!(lines[at].starts_with("pub fn "), "{}", lines[at]);
        let (head, _) = head(lines, at);
        let (generics, params) = signature(&head);
        assert!(!generics.contains('<'), "std::http::{function}: {head}");
        for (_, ty) in &params {
            assert!(
                matches!(ty.as_str(), "Method" | "String" | "List<(String, String)>"),
                "std::http::{function} takes a {ty}: {head}"
            );
        }
        assert!(
            lines.iter().any(|l| l == "pub exposed type Method {"),
            "std::http declares no Method"
        );
        let method = holds_no_function_value(lines, "Method", &mut Vec::new());
        assert_eq!(method, Ok(()), "std::http::{function}");
    }

    /// The exceptions are listed apart (D-2083, D-2089, D-2093): sorted
    /// without duplicates and outside [`FRAME_KEEPING`], each fails
    /// [`check_calls`], so it could not be in the table, and each is a
    /// public clock read of `std::time`, the `_at` function that
    /// `@std_call_site` names for a public log function of `std::log`, the
    /// public `capture` of `std::log`, which takes one function value,
    /// `body`, and calls it but never in tail position, or the public
    /// `run` or `output` of `std::process`. Every public log
    /// function has its `_at` among them. `run` and `output` keep their
    /// frame safely because the only function values they call are std's
    /// own: each takes one `Command` and no function value, and
    /// `Command`, with the types of `std::process` it holds, holds none.
    /// So may the public client functions of `std::http` (D-2235): each
    /// takes only a `Method`, text and a list of headers, none of which
    /// holds a function value, so the only function values it calls are
    /// std's own; `serve` and `serve_on` are not among them.
    #[test]
    fn the_exceptions_fail_the_check_and_are_each_of_a_kind_that_keeps_the_frame() {
        assert!(
            FRAME_KEEPING_EXCEPTIONS.windows(2).all(|w| w[0] < w[1]),
            "{FRAME_KEEPING_EXCEPTIONS:?}"
        );
        let mut std = Std::default();
        for &(module, function) in FRAME_KEEPING_EXCEPTIONS {
            assert!(
                !FRAME_KEEPING.contains(&(module, function)),
                "{module}::{function} is in both tables"
            );
            assert!(keeps_frame(module, function));
            let at = std
                .module(module)
                .find_fn(function)
                .unwrap_or_else(|| panic!("{module}::{function} is not in std"));
            let checked = check_calls(&mut std, module, at, &mut Vec::new());
            assert!(
                checked.is_err(),
                "{module}::{function} passes the check, so it belongs in FRAME_KEEPING"
            );
            match module {
                "std::time" => {
                    assert!(std.module(module).lines[at].starts_with("pub fn "));
                }
                "std::process" => {
                    assert!(matches!(function, "run" | "output"), "{module}::{function}");
                    let lines = &std.module(module).lines;
                    assert!(lines[at].starts_with("pub fn "));
                    let (head, _) = head(lines, at);
                    let (_, params) = signature(&head);
                    assert!(
                        !params.iter().any(|(_, ty)| holds_fn(ty)),
                        "{module}::{function} takes a function value: {head}"
                    );
                    assert_eq!(
                        params.iter().map(|(_, ty)| ty.as_str()).collect::<Vec<_>>(),
                        ["Command"],
                        "{module}::{function}"
                    );
                    let command = holds_no_function_value(lines, "Command", &mut Vec::new());
                    assert_eq!(command, Ok(()), "{module}::{function}");
                }
                "std::http" => check_http_client(&std.module(module).lines, at, function),
                "std::log" if function == "capture" => {
                    let lines = &std.module(module).lines;
                    assert!(lines[at].starts_with("pub fn "), "{}", lines[at]);
                    let (head, end) = head(lines, at);
                    let (_, params) = signature(&head);
                    assert_eq!(
                        params
                            .iter()
                            .map(|(name, _)| name.as_str())
                            .collect::<Vec<_>>(),
                        ["body"],
                        "{head}"
                    );
                    // The body's statements, up to the brace that closes
                    // the function: one calls `body` (through
                    // `context::provide`), and the last, the result, does
                    // not, so `body` is never called in tail position.
                    let code: Vec<&str> = lines
                        .iter()
                        .skip(end.saturating_add(1))
                        .take_while(|line| *line != "}")
                        .map(String::as_str)
                        .collect();
                    assert!(
                        code.iter()
                            .any(|line| line.trim_start().starts_with("let ")
                                && line.contains("body")),
                        "capture does not call its body: {code:?}"
                    );
                    let last = code.last().expect("capture has a body");
                    assert!(
                        !last.contains("body"),
                        "capture tail-calls its body: {last}"
                    );
                }
                "std::log" => {
                    let attribute = format!("@std_call_site({function})");
                    let lines = &std.module(module).lines;
                    let named = lines.iter().position(|l| *l == attribute);
                    assert!(
                        named.is_some_and(|line| lines
                            .get(line.saturating_add(1))
                            .is_some_and(|l| l.starts_with("pub fn "))),
                        "no public log function has {attribute}"
                    );
                }
                _ => panic!(
                    "{module}::{function} is no clock read, log call, process run or http call"
                ),
            }
        }
        let log = std.module("std::log");
        for line in &log.lines {
            if let Some(rest) = line.strip_prefix("@std_call_site(") {
                let function = rest.trim_end_matches(')');
                assert!(
                    FRAME_KEEPING_EXCEPTIONS.contains(&("std::log", function)),
                    "std::log::{function} is no exception"
                );
            }
        }
    }

    /// Every public function of `std::http` whose head returns a response
    /// is a client function and is among [`FRAME_KEEPING_EXCEPTIONS`], and
    /// every other, `serve` and `serve_on` among them, keeps no frame, so a
    /// client function added later cannot fall back to D-1059's place
    /// (D-2235).
    #[test]
    fn every_http_function_that_returns_a_response_keeps_its_frame() {
        let mut std = Std::default();
        let http = std.module("std::http");
        let mut clients = Vec::new();
        for at in http.pub_fns() {
            let function = fn_name(&http.lines[at]).unwrap();
            let (_, end) = head(&http.lines, at);
            let returns_response = http.lines[end].ends_with("-> Result<Response, Error> {");
            assert_eq!(
                returns_response,
                FRAME_KEEPING_EXCEPTIONS.contains(&("std::http", function.as_str())),
                "std::http::{function}: {}",
                http.lines[end]
            );
            if returns_response {
                clients.push(function);
            }
        }
        assert_eq!(
            clients.len(),
            FRAME_KEEPING_EXCEPTIONS
                .iter()
                .filter(|&&(module, _)| module == "std::http")
                .count(),
            "{clients:?}"
        );
        assert!(!keeps_frame("std::http", "serve"));
        assert!(!keeps_frame("std::http", "serve_on"));
    }

    /// D-2218: a tail call from code outside `std` to `net::listen` or
    /// `net::connect` is lowered as a call followed by a return, so a world
    /// line or a deadlock line of a case names the user's call.
    #[test]
    fn tail_calls_to_listen_and_connect_keep_their_frame_outside_std() {
        let source = "import std::io
import std::net

fn open(port: Int) -> Result<net::Listener, io::Error> {
  net::listen(\"127.0.0.1\", port)
}

fn dial(port: Int) -> Result<net::Connection, io::Error> {
  net::connect(\"127.0.0.1\", port)
}

fn main() {
  let _ = open(0)
  let _ = dial(1)
  Nil
}
";
        let lowered = crate::test_support::lower_source(&[("", source)]);
        for (key, callee) in [
            ("app::open", "std::net::listen"),
            ("app::dial", "std::net::connect"),
        ] {
            let dump = lowered.function("app", key);
            // The blocks only, without the header.
            let text = dump
                .lines()
                .skip_while(|l| !l.starts_with("bb"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!text.contains("tail_call"), "{key}:\n{text}");
            assert!(text.contains(&format!("call {callee}(")), "{key}:\n{text}");
            assert!(text.contains("return _"), "{key}:\n{text}");
            // The call has its location, which the report prints (D-856).
            let unit = lowered.unit("app");
            let f = unit
                .functions
                .iter()
                .find(|f| {
                    crate::dump_function(unit, f)
                        .unwrap()
                        .strip_prefix("fn ")
                        .is_some_and(|rest| rest.starts_with(&format!("{key}(")))
                })
                .unwrap();
            assert_eq!(f.call_locs.len(), 1, "{key}: {:?}", f.call_locs);
        }
    }

    /// D-2235: a tail call from code outside `std` to a client function of
    /// `std::http` is lowered as a call followed by a return, so a world
    /// line or a deadlock line of a case inside it names the user's call. A
    /// tail call to `http::serve_on` stays a tail call (D-1059).
    #[test]
    fn tail_calls_to_the_http_client_keep_their_frame_and_serve_on_does_not() {
        let source = "import std::http
import std::net

fn fetch(port: Int) -> Result<http::Response, http::Error> {
  http::get(\"http://127.0.0.1:{port}/\")
}

fn sent(port: Int) -> Result<http::Response, http::Error> {
  http::send(http::Post, \"http://127.0.0.1:{port}/\", [], \"body\")
}

fn served(listener: net::Listener) -> Result<Nil, http::Error> {
  http::serve_on(listener, fn(_) { http::text(200, \"ok\") })
}

fn main() {
  let _ = fetch(1)
  let _ = sent(1)
  case net::listen(\"127.0.0.1\", 0) {
    Ok(listener) => {
      let _ = served(listener)
      Nil
    }
    Err(_) => Nil
  }
}
";
        let lowered = crate::test_support::lower_source(&[("", source)]);
        let blocks = |key: &str| {
            lowered
                .function("app", key)
                .lines()
                .skip_while(|l| !l.starts_with("bb"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        for (key, callee) in [
            ("app::fetch", "std::http::get"),
            ("app::sent", "std::http::send"),
        ] {
            let text = blocks(key);
            assert!(!text.contains("tail_call"), "{key}:\n{text}");
            assert!(text.contains(&format!("call {callee}(")), "{key}:\n{text}");
        }
        let text = blocks("app::served");
        assert!(text.contains("tail_call"), "app::served:\n{text}");
    }

    /// The checks of a fixture module `std::test` from its line `at`.
    fn check_fixture(text: &str, function: &str) -> Result<bool, String> {
        let mut std = Std::default();
        std.modules
            .insert("std::test".to_owned(), Module::new(text));
        let at = std.module("std::test").find_fn(function).unwrap();
        check_calls(&mut std, "std::test", at, &mut Vec::new())
    }

    /// A function that calls a function value fails the check, also through
    /// a helper of another module, a dictionary, a computed callee or a bare
    /// pipe stage, and so does one that hands a function value to a kernel
    /// that may call it, or one that reaches no `@std_context` kernel.
    #[test]
    fn the_check_refuses_function_values_and_plain_kernels() {
        let kernels = "@std_context
@external(native, \"cheby_test_context\")
fn sys_context(n: Int) -> Int

@external(native, \"cheby_test_plain\")
fn sys_plain(n: Int) -> Int

@std_context
@external(native, \"cheby_test_run\")
fn sys_run(f: fn() -> Int) -> Int
";
        let refused = [
            (
                "calls_back",
                "calls its function value `f`",
                "fn calls_back(r: Int) -> Int {
  helper(r, fn(n) { n })
}
fn helper(r: Int, f: fn(Int) -> Int) -> Int {
  f(r)
}
",
            ),
            (
                "total",
                "calls its function value",
                "import std::list

fn total(xs: List<Int>) -> Int {
  list::fold(xs, 0, add)
}
",
            ),
            (
                "shown",
                "has a bounded type parameter",
                "fn shown<T: Show>(x: T) -> Int {
  sys_context(1)
}
",
            ),
            (
                "computed",
                "calls a computed value",
                "fn computed() -> Int {
  pick()()
}
fn pick() -> fn() -> Int {
  fn() { 1 }
}
",
            ),
            (
                "piped",
                "has a pipe stage that is a bare name",
                "fn piped(n: Int) -> Int {
  n
  |> sys_context
}
",
            ),
            (
                "runs",
                "hands a function value to `sys_run`",
                "fn runs(f: fn() -> Int) -> Int {
  sys_run(f)
}
",
            ),
            (
                "runs_closure",
                "hands a function value to `sys_run`",
                "fn runs_closure(n: Int) -> Int {
  sys_run(fn() { sys_context(n) })
}
",
            ),
        ];
        for (function, why, text) in refused {
            let text = format!("{kernels}\n{text}");
            let error = check_fixture(&text, function).expect_err(function);
            assert!(error.contains(why), "{function}: {error}");
        }
        let plain = format!(
            "{kernels}
fn plain(n: Int) -> Int {{
  sys_plain(n)
}}

fn context(n: Int) -> Int {{
  let shown = \"{{sys_plain(n)}} (in a string)\" // a comment (too)
  sys_context(sys_plain(n))
}}
"
        );
        assert_eq!(check_fixture(&plain, "plain"), Ok(false));
        assert_eq!(check_fixture(&plain, "context"), Ok(true));
    }

    /// A function that hands its function value to a spawn passes the
    /// check, also when the value is called inside a closure (D-1059).
    #[test]
    fn the_check_accepts_a_function_value_handed_to_a_spawn() {
        let spawns = "@std_context
@external(native, \"cheby_test_spawn\")
fn sys_spawn(f: fn() -> Int)

fn spawn(f: fn() -> Int) {
  sys_spawn(f)
}

fn spawn_wrapped(f: fn() -> Int) {
  sys_spawn(fn() { f() + 1 })
}
";
        let mut std = Std::default();
        std.modules
            .insert("std::fiber".to_owned(), Module::new(spawns));
        for function in ["spawn", "spawn_wrapped"] {
            let at = std.module("std::fiber").find_fn(function).unwrap();
            assert_eq!(
                check_calls(&mut std, "std::fiber", at, &mut Vec::new()),
                Ok(true),
                "{function}"
            );
        }
    }
}
