use cheby_driver::analysis::DocPart;
use cheby_test_support::cache::FreshDir;

use super::*;

fn function(name: &str, signature: &str, doc: &str) -> DocItem {
    DocItem {
        name: name.to_owned(),
        kind: DefKind::Fn,
        signature: signature.to_owned(),
        doc: (!doc.is_empty()).then(|| doc.to_owned()),
        deprecated: None,
        targets: Targets::ALL,
        parts: Vec::new(),
        satisfies: Vec::new(),
    }
}

fn package(modules: Vec<DocModule>) -> DocPackage {
    DocPackage {
        name: "app".to_owned(),
        version: "0.1.0".to_owned(),
        description: None,
        output: None,
        modules,
    }
}

fn module(path: &str, items: Vec<DocItem>) -> DocModule {
    DocModule {
        path: path.to_owned(),
        doc: None,
        items,
    }
}

/// Two modules: the root, and one with a type.
fn two() -> DocPackage {
    let shape = DocItem {
        kind: DefKind::Type,
        parts: vec![DocPart {
            name: "Circle.radius".to_owned(),
            doc: "Half the *width*.".to_owned(),
        }],
        satisfies: vec![
            DocInterface {
                name: "Show".to_owned(),
                when: vec!["T: Show".to_owned()],
            },
            DocInterface {
                name: "ops::Compare".to_owned(),
                when: Vec::new(),
            },
        ],
        ..function("Shape", "pub type Shape<T>", "A shape.")
    };
    package(vec![
        module(
            "app",
            vec![function(
                "area",
                "pub fn area(shape: shapes::Shape<Int>) -> Int",
                "The area.",
            )],
        ),
        DocModule {
            doc: Some("The shapes. Drawn ones.".to_owned()),
            ..module("app::shapes", vec![shape])
        },
    ])
}

fn text<'s>(files: &'s [SiteFile], name: &str) -> &'s str {
    &files.iter().find(|file| file.name == name).unwrap().text
}

fn html(markdown_text: &str) -> String {
    let package = two();
    let links = Links {
        package: &package,
        module: &package.modules[1],
    };
    let mut out = String::new();
    markdown(markdown_text, 3, &links, &mut out);
    out
}

#[test]
fn a_page_for_each_module_and_its_shared_files() {
    let files = site(&two());
    let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "index.html",
            "app.shapes.html",
            "cheby-doc.css",
            "cheby-doc.js"
        ]
    );
    for file in &files {
        let first = file.text.lines().next().unwrap();
        assert!(first.contains(MARKER), "{}: {first}", file.name);
    }
    let index = text(&files, "index.html");
    assert!(
        index.contains("<dt><a href=\"app.shapes.html\">app::shapes</a></dt>"),
        "{index}"
    );
    // Only the first sentence of a module's comment is in the list.
    assert!(index.contains("<p>The shapes.</p>"), "{index}");
    assert!(
        text(&files, "cheby-doc.js")
            .contains("  [\"Shape\", \"app::shapes\", \"app.shapes.html#Shape\"],\n")
    );
}

/// The name of a type of another module leads to that module's page.
#[test]
fn names_in_signatures_are_links() {
    let files = site(&two());
    let index = text(&files, "index.html");
    assert!(
        index.contains("shapes::<a class=\"t\" href=\"app.shapes.html#Shape\">Shape</a>"),
        "{index}"
    );
    // `Int` is none of the package's.
    assert!(index.contains("<span class=\"t\">Int</span>"), "{index}");
}

#[test]
fn a_type_shows_its_parts_and_interfaces() {
    let files = site(&two());
    let page = text(&files, "app.shapes.html");
    assert!(
        page.contains(
            "<dt><code>Circle.radius</code></dt>\n<dd>\n<p>Half the <em>width</em>.</p>\n</dd>"
        ),
        "{page}"
    );
    assert!(
        page.contains(
            "Satisfies <code><span class=\"t\">Show</span></code> when \
             <code><span class=\"t\">T</span>: <span class=\"t\">Show</span></code>, \
             <code>ops::<span class=\"t\">Compare</span></code></p>"
        ),
        "{page}"
    );
}

#[test]
fn deprecations_targets_and_empty_packages_are_noted() {
    let old = DocItem {
        deprecated: Some("Use `area`.".to_owned()),
        targets: Targets::NONE.with(Target::Js),
        ..function("size", "pub fn size() -> Int", "")
    };
    let files = site(&package(vec![module("app", vec![old])]));
    let index = text(&files, "index.html");
    assert!(
        index.contains("<strong>Deprecated</strong></p>\n<p>Use <code>area</code>.</p>"),
        "{index}"
    );
    assert!(index.contains("Only on <code>js</code>."), "{index}");

    let files = site(&package(vec![module("app", Vec::new())]));
    assert!(text(&files, "index.html").contains("has no <code>pub</code> items"));
}

/// A name of the package and what its manifest says cannot end a tag.
#[test]
fn text_is_escaped() {
    let files = site(&DocPackage {
        description: Some("\"a\" <b> & c".to_owned()),
        ..package(vec![module("app", Vec::new())])
    });
    let index = text(&files, "index.html");
    assert!(
        index.contains("content=\"&quot;a&quot; &lt;b&gt; &amp; c\""),
        "{index}"
    );
    assert!(!index.contains("<b>"), "{index}");
}

#[test]
fn markdown_headings_go_down_and_html_is_text() {
    assert_eq!(html("# Panics"), "<h4>Panics</h4>\n");
    assert_eq!(html("#### Deep"), "<h6>Deep</h6>\n");
    assert_eq!(
        html("A List<Int> here."),
        "<p>A List&lt;Int&gt; here.</p>\n"
    );
    let block = html("<script>alert(1)</script>");
    assert!(!block.contains("<script"), "{block}");
}

#[test]
fn code_blocks_by_their_tags() {
    let coloured = "<pre class=\"example\"><code><span class=\"k\">let</span> x = \
                    <span class=\"n\">1</span></code></pre>\n";
    let block = |tag: &str| html(&format!("```{tag}\nlet x = 1\n```"));
    for tag in ["", "cheby", "cheby no_run", "ignore"] {
        assert_eq!(block(tag), coloured, "{tag}");
    }
    assert_eq!(
        block("cheby should_panic"),
        format!("{coloured}<p class=\"note\">This example panics.</p>\n")
    );
    assert_eq!(
        block("cheby compile_fail"),
        format!("{coloured}<p class=\"note\">This example does not compile.</p>\n")
    );
    for tag in ["text", "js", "json"] {
        assert_eq!(block(tag), "<pre><code>let x = 1</code></pre>\n", "{tag}");
    }
    assert_eq!(
        html("    let x = 1"),
        "<pre><code>let x = 1</code></pre>\n",
        "an indented block is no example"
    );
}

#[test]
fn writing_replaces_and_removes_only_its_own_files() {
    let base = FreshDir::create("cheby-doc-write").unwrap();
    let dir = base.path().join("docs");
    let names = || {
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index.html"), placeholder("app")).unwrap();
    std::fs::write(dir.join("notes.html"), "<p>mine</p>\n").unwrap();
    write_site(&dir, &site(&two())).unwrap();
    assert_eq!(
        names(),
        [
            "app.shapes.html",
            "cheby-doc.css",
            "cheby-doc.js",
            "index.html",
            "notes.html"
        ]
    );
    // The page of a module that is gone goes too.
    write_site(&dir, &site(&package(vec![module("app", Vec::new())]))).unwrap();
    assert_eq!(
        names(),
        ["cheby-doc.css", "cheby-doc.js", "index.html", "notes.html"]
    );
}

#[test]
fn a_file_of_the_users_stops_the_write() {
    let base = FreshDir::create("cheby-doc-foreign").unwrap();
    let dir = base.path();
    std::fs::write(dir.join("index.html"), "<p>mine</p>\n").unwrap();
    let error = write_site(dir, &site(&two())).unwrap_err();
    assert!(
        matches!(&error, WriteError::NotOurs(path) if path.ends_with("index.html")),
        "{error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("index.html")).unwrap(),
        "<p>mine</p>\n"
    );
    assert!(!dir.join("cheby-doc.css").exists());
}
