//! Programs through the emitter.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use crate::print::quoted;
use crate::record::{Body, Callee, ItemKind, Op, ParamKind, Record, RecordUnit, Ret, Span, Symbol};
use crate::test_support::{Built, build};

/// One module with the items of every record, each call a plain one: enough to
/// run a program that neither waits nor needs a trampoline.
fn plain(built: &Built, counted: bool) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap();
    let mut imports = std::collections::BTreeSet::new();
    let mut code = String::new();
    let mut defined = std::collections::BTreeSet::new();
    for (name, value) in &built.consts {
        writeln!(code, "const {name} = {value};").unwrap();
    }
    for record in &built.records {
        for item in &record.items {
            if !defined.insert(item.name.clone()) {
                continue;
            }
            let body = match &item.counted {
                Some(body) if counted => body,
                _ => &item.body,
            };
            let mut w = Plain {
                record,
                body,
                out: String::new(),
            };
            match item.kind {
                ItemKind::Function => {
                    w.out.push_str("function ");
                    w.out.push_str(&item.name);
                    w.func(0, false);
                    let params: Vec<String> = item
                        .params
                        .iter()
                        .enumerate()
                        .map(|(n, p)| match p.kind {
                            ParamKind::Plain => format!("a{n}"),
                            ParamKind::Unboxed => format!("a{n}.v"),
                        })
                        .collect();
                    let names: Vec<String> =
                        (0..item.params.len()).map(|n| format!("a{n}")).collect();
                    let call = format!("{}({})", item.name, params.join(", "));
                    let call = match item.ret {
                        Ret::Uniform => call,
                        Ret::Float => format!("new $Float({call})"),
                        Ret::F32 => format!("new $F32({call})"),
                    };
                    write!(
                        w.out,
                        "\nconst {}$v = ({}) => {call};",
                        item.name,
                        names.join(", ")
                    )
                    .unwrap();
                }
                ItemKind::Value => {
                    write!(w.out, "const {} = ", item.name).unwrap();
                    w.ops(0, u32::try_from(body.ops.len()).unwrap());
                    w.out.push(';');
                }
                ItemKind::Code => w.ops(0, u32::try_from(body.ops.len()).unwrap()),
            }
            code.push_str(&w.out);
            code.push_str("\n\n");
        }
        for symbol in &record.symbols {
            match symbol {
                Symbol::Item(_) => {}
                Symbol::Runtime { file, name } => {
                    imports.insert((
                        name.to_string(),
                        format!("{}/runtime-js/{file}", root.display()),
                    ));
                }
                Symbol::Foreign { module, file, name } => {
                    let path = module.replace("::", "/");
                    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
                    let file = file.trim_start_matches("./");
                    let path = format!("{}/{dir}/{file}", root.display());
                    imports.insert((format!("{name} as {}", foreign(module, file, name)), path));
                }
            }
        }
    }
    imports.insert((
        "$Float".to_owned(),
        format!("{}/runtime-js/rt.mjs", root.display()),
    ));
    imports.insert((
        "$F32".to_owned(),
        format!("{}/runtime-js/rt.mjs", root.display()),
    ));
    let mut out = String::new();
    for (name, file) in imports {
        writeln!(out, "import {{ {name} }} from {};", quoted(&file)).unwrap();
    }
    out + &code
}

/// A name of its own for each export, since a module may take the same name
/// from two files.
fn foreign(module: &str, file: &str, name: &str) -> String {
    let file = file
        .trim_start_matches("./")
        .replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    format!("{}$js${file}${name}", module.replace("::", "$"))
}

struct Plain<'a> {
    record: &'a Record,
    body: &'a Body,
    out: String,
}

impl Plain<'_> {
    fn func(&mut self, id: u32, arrow: bool) {
        let f = &self.body.funcs[usize::try_from(id).unwrap()];
        self.out.push('(');
        self.ops(f.params.start, f.params.end);
        self.out.push_str(if arrow { ") => " } else { ") " });
        if f.concise && !f.temp {
            self.ops(f.body.start, f.body.end);
            return;
        }
        self.out.push('{');
        if f.temp {
            self.out.push_str(" let $r;");
        }
        if f.concise {
            self.out.push_str(" return ");
        }
        self.ops(f.body.start, f.body.end);
        self.out.push('\n');
        for _ in 0..f.indent {
            self.out.push_str("  ");
        }
        self.out.push('}');
    }

    fn span(&mut self, s: Span) {
        self.ops(s.start, s.end);
    }

    fn symbol(&self, id: crate::record::SymbolId) -> String {
        match &self.record.symbols[usize::try_from(id.0).unwrap()] {
            Symbol::Item(name) | Symbol::Runtime { name, .. } => name.to_string(),
            Symbol::Foreign { module, file, name } => foreign(module, file, name),
        }
    }

    fn ops(&mut self, mut at: u32, end: u32) {
        while at < end {
            let op = self.body.ops[usize::try_from(at).unwrap()];
            at = at.saturating_add(1);
            match op {
                Op::Text { start, end } => {
                    let range = usize::try_from(start).unwrap()..usize::try_from(end).unwrap();
                    self.out.push_str(self.body.text.get(range).unwrap());
                }
                Op::Sym(id) => self.out.push_str(&self.symbol(id)),
                Op::FnValue(id) => {
                    let name = self.symbol(id);
                    write!(self.out, "{name}$v").unwrap();
                }
                Op::At { .. } => {}
                Op::Func(id) => {
                    self.func(id, true);
                    at = self.body.funcs[usize::try_from(id).unwrap()].end;
                }
                Op::Site(id) => {
                    let site = &self.body.sites[usize::try_from(id).unwrap()];
                    match &site.callee {
                        Callee::Direct(id) | Callee::Js { callee: id, .. } => {
                            self.out.push_str(&self.symbol(*id));
                        }
                        Callee::Indirect(_) => self.span(site.callee_ops),
                    }
                    self.out.push('(');
                    for (n, arg) in site.args.iter().enumerate() {
                        if n > 0 {
                            self.out.push_str(", ");
                        }
                        self.span(arg.ops);
                    }
                    self.out.push(')');
                    at = site.end;
                }
            }
        }
    }
}

/// Runs `code` with node and gives what it wrote.
fn node(name: &str, code: &str, args: &[&str]) -> String {
    let dir = std::env::temp_dir().join(format!("cheby-js-emit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{name}.mjs"));
    std::fs::write(&file, code).unwrap();
    let out = Command::new("node").args(args).arg(&file).output().unwrap();
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if std::env::var_os("CHEBY_JS_KEEP").is_none() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    assert!(out.status.success(), "{text}");
    text
}

/// The items of the package's own records as text.
fn own(built: &Built) -> String {
    let own = Built {
        records: built
            .records
            .iter()
            .filter(|r| r.module.starts_with("app") && r.unit != RecordUnit::Entries)
            .cloned()
            .collect(),
        main: String::new(),
        consts: Vec::new(),
        dump: String::new(),
    };
    plain(&own, false)
        .lines()
        .filter(|l| !l.starts_with("import "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn all_of_std_parses() {
    let mut modules: Vec<String> =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std"))
            .unwrap()
            .filter_map(|e| {
                let name = e.unwrap().file_name().to_string_lossy().into_owned();
                name.strip_suffix(".cheby")
                    .map(|m| format!("import std::{m}"))
            })
            .collect();
    modules.sort();
    let source = format!("{}\n\nfn main() {{\n  Nil\n}}\n", modules.join("\n"));
    let built = build(&[("", &source)], false, false);
    if let Some(path) = std::env::var_os("CHEBY_JS_DUMP") {
        std::fs::write(path, &built.dump).unwrap();
    }
    for record in &built.records {
        assert_eq!(Record::decode(&record.encode()).as_ref(), Ok(record));
    }
    node("plain", &plain(&built, false), &["--check"]);
    node("counted", &plain(&built, true), &["--check"]);
}

/// The emitter gives a kernel the place of its call exactly where the
/// kernel's last parameter is `location`.
#[test]
fn the_kernels_that_take_a_location_get_one() {
    let std = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(std).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "mjs") {
            continue;
        }
        let module = path.file_stem().unwrap().to_string_lossy().into_owned();
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            if let Some((name, rest)) = line
                .strip_prefix("export const ")
                .and_then(|l| l.split_once(" = ("))
                && let Some((params, _)) = rest.split_once(") =>")
                && params.split(", ").last() == Some("location")
            {
                found.push(format!("std::{module}::{name}"));
            }
        }
    }
    found.sort();
    let mut expected: Vec<String> = super::js_call::LOCATED
        .iter()
        .flat_map(|(m, names)| names.iter().map(move |n| format!("{m}::{n}")))
        .collect();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn probe() {
    let Some(path) = std::env::var_os("CHEBY_JS_PROBE") else {
        return;
    };
    let source = std::fs::read_to_string(path).unwrap();
    let built = build(&[("", &source)], false, true);
    println!("{}\n{}", built.dump, own(&built));
    let code = format!("{}\nconsole.log({}());", plain(&built, false), built.main);
    println!("{}", node("probe", &code, &[]));
}
