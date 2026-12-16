//! `--bundle`: one ES module of the generated code and the hand-written files
//! (D-2256, ADR-0092), and `--minify` (D-2257).
//!
//! Each hand-written file becomes one function scope, after those that it
//! imports, and the generated code follows at the top:
//!
//! ```js
//! import { createHash } from "node:crypto";
//!
//! // runtime-js/rt.mjs
//! const { $dup, $some } = (() => {
//! …
//! return { $dup, $some };
//! })();
//!
//! // src/sqlite.mjs
//! const { open: geo$sqlite$open } = (() => {
//! …
//! ```
//!
//! The text of a file is copied, and nothing in it is renamed. A name that it
//! imports is a constant of the bundle, under the same name where that is
//! free. The engines take such a constant for the function that it is, so a call across files costs what a call inside one costs, which is
//! less than a call of an imported function in a directory build.
//!
//! The bundle starts the program only when the host runs it, not when another
//! module imports it (`runtime-js/entry.mjs`). Both find `run` in it.

use oxc_sourcemap::{OwnedSourceMap, SourceMap};

use crate::foreign::{Error, Files, Target};

mod minify;
mod module;
mod names;
mod reach;
#[cfg(test)]
mod tests;
mod writer;

pub use module::What;
use module::outline;
use names::Names;
use reach::{Origin, Reach};
use writer::Writer;

/// What the last line of a bundle uses: the file, its export and the name in
/// the bundle.
const START: [(&str, &str, &str); 2] = [
    ("runtime-js/entry.mjs", "$isEntry", "$isEntry"),
    ("runtime-js/program.mjs", "finish", "$finish"),
];

/// The generated code of a program, as one flat text.
#[derive(Clone, Debug)]
pub struct Program<'a> {
    /// Statements whose top-level names are unique in the program. It has no
    /// `import` and no `export`.
    pub text: &'a str,
    /// The map of `text` to the Cheby sources.
    pub map: Option<&'a SourceMap<'a>>,
    /// What `text` takes from other modules.
    pub imports: Vec<Import>,
    /// The name of the function in `text` that is `run` (D-2254).
    pub run: &'a str,
}

/// A name that the generated code takes from another module.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Import {
    pub from: Target,
    pub what: What,
    /// The name in the generated code. It is unique in the program, and has a
    /// `$`, so that no hand-written file means something else by it.
    pub local: String,
}

/// How a bundle is written.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Options {
    /// Whether to make a source map.
    pub map: bool,
    pub minify: bool,
}

/// A bundle.
#[derive(Debug)]
pub struct Bundle {
    /// The module, which ends with a line break. It names no source map.
    pub text: String,
    /// Its source map, with the texts of the sources.
    pub map: Option<OwnedSourceMap>,
}

/// Joins `program` and the hand-written files that it reaches.
///
/// # Errors
///
/// With every module form in those files that a bundle cannot hold.
pub fn bundle(
    files: &mut Files<'_>,
    program: &Program<'_>,
    options: Options,
) -> Result<Bundle, Vec<Error>> {
    let mut imports = program.imports.clone();
    for (file, name, local) in START {
        files.add_embedded(file).map_err(|e| vec![e])?;
        imports.push(Import {
            from: Target::File(file.to_owned()),
            what: What::Name(name.to_owned()),
            local: local.to_owned(),
        });
    }
    let joined = join(files, program, &imports, options.map)?;
    if options.minify {
        minify::minify(joined).map_err(|message| internal(&message))
    } else {
        Ok(joined)
    }
}

/// An error of `cheby` itself.
fn internal(message: &str) -> Vec<Error> {
    vec![Error {
        place: None,
        message: format!("internal error: the bundle is wrong: {message}"),
    }]
}

fn join(
    files: &Files<'_>,
    program: &Program<'_>,
    imports: &[Import],
    map: bool,
) -> Result<Bundle, Vec<Error>> {
    let mut roots: Vec<String> = Vec::new();
    for import in imports {
        if let Target::File(place) = &import.from
            && !roots.contains(place)
        {
            roots.push(place.clone());
        }
    }
    let mut reach = Reach::new(files, &roots)?;
    let mut wanted = Vec::with_capacity(imports.len());
    for import in imports {
        let origin = match (&import.from, &import.what) {
            (Target::File(place), What::All) => Some(Origin::File(place.clone())),
            (Target::File(place), What::Name(name)) => reach.export(place, name),
            (Target::Host(specifier), what) => Some(Origin::Host {
                specifier: specifier.clone(),
                what: what.clone(),
            }),
        };
        let Some(origin) = origin else {
            return Err(internal(&format!("nothing exports `{}`", import.local)));
        };
        wanted.push((origin, import.local.as_str()));
    }
    reach.add(wanted.iter().map(|(origin, _)| origin.clone()).collect());

    let outline = outline(program.text).map_err(|at| internal(&at.message))?;
    let order = reach.order(&roots);
    let names = Names::choose(&reach, &order, &wanted, outline)?;

    let mut out = Writer::default();
    names.write_host_imports(&reach, &order, &mut out);
    let mut sources = Vec::with_capacity(order.len());
    for place in &order {
        let Some(file) = files.get(place) else {
            continue;
        };
        out.start_block();
        out.push(&format!("// {}\n", file.shown));
        names.write_file(&reach, place, (sources.len(), &file.text), &mut out);
        sources.push((file.shown.as_str(), &*file.text));
    }
    out.start_block();
    names.write_rest(&reach, &wanted, &mut out);
    out.program(program.text);
    out.end_line();
    out.start_block();
    if program.run == "run" {
        out.push("export { run };\n");
    } else {
        out.push(&format!("export {{ {} as run }};\n", program.run));
    }
    // As `main.mjs` of a directory build does.
    out.push(&format!(
        "if ($isEntry(import.meta)) {}().then($finish);\n",
        program.run
    ));
    let map = map.then(|| out.map(&sources, program.map));
    Ok(Bundle {
        text: out.text,
        map,
    })
}
