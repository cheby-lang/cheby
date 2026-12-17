//! Tests of `memory`: the answers of the views and the effects of the
//! commands, with real facts read in process.

use serde_json::{Value, json};

use super::{MESSAGE_CHARS, REFRESH_COMMAND, REPORT_COMMAND, SHOW_COMMAND};
use super::{execute, view_mir, view_ownership};
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::features::stdlib::StdService;
use crate::features::{Analyzed, CancelToken, MemoryByRoot, RequestCx, RequestError};
use crate::server::{ClientCaps, Effect, MemoryFacts, Settings};
use crate::text::lines::PositionEncoding;
use crate::text::uri::{UriMap, path_to_uri};

const MAIN: &str = "fn pair(a: String) -> (String, String) {
  (a, a)
}

fn main() {
  let _ = pair(\"a\")
}
";

/// Calls `f` with a request's context, the package's analysis and the URI
/// of its module, without facts unless `facts`.
fn with_cx(name: &str, facts: bool, f: impl FnOnce(&RequestCx<'_>, &Analyzed, &str)) {
    let temp = Temp::package(name, &[("main.cheby", MAIN)]);
    let path = temp.src("main.cheby");
    let analyzed = analyze(&temp.0, &[(path.clone(), MAIN)]);
    let mut memory = MemoryByRoot::new();
    if facts {
        let read = std::sync::Arc::new(MemoryFacts::read(&temp.0));
        memory.insert(analyzed.snapshot.root().to_path_buf(), read);
    }
    let (settings, cancel) = (Settings::default(), CancelToken::new());
    // With no std there is no directory to write a text to, so it is shown
    // as a message even when the client opens documents.
    let (std, uris) = (StdService::none(), UriMap::new());
    let caps = ClientCaps {
        show_document: true,
        ..ClientCaps::default()
    };
    let cx = RequestCx {
        settings: &settings,
        caps: &caps,
        encoding: PositionEncoding::Utf16,
        cancel: &cancel,
        std: &std,
        constants: None,
        memory,
        uris: &uris,
        reports: None,
    };
    f(&cx, &analyzed, path_to_uri(&path).unwrap().as_str());
}

/// The message that `command` shows, its only effect.
fn message(cx: &RequestCx<'_>, analyzed: &Analyzed, command: &str, arguments: &[Value]) -> String {
    let output = execute(cx, &[analyzed], command, arguments)
        .unwrap()
        .unwrap();
    assert_eq!(output.value, Value::Null);
    let [Effect::Notify { method, params }] = output.effects.as_slice() else {
        panic!("{:?}", output.effects);
    };
    assert_eq!(*method, "window/showMessage");
    params["message"].as_str().unwrap().to_owned()
}

/// A view is of the function at the position, or of the whole document,
/// and `null` where no function is (D-2379).
#[test]
fn a_view_is_of_a_function_or_the_document() {
    with_cx("memory_view", true, |cx, analyzed, uri| {
        let at = |line: Option<u32>| {
            let mut params = json!({ "textDocument": { "uri": uri } });
            if let Some(line) = line {
                params["position"] = json!({ "line": line, "character": 2 });
            }
            params
        };
        let shown = |params| view_ownership(cx, analyzed, params).unwrap().value;
        let pair = shown(at(Some(1)));
        assert!(pair.as_str().unwrap().contains("`pair`"), "{pair}");
        assert!(!pair.as_str().unwrap().contains("`main`"), "{pair}");
        let all = shown(at(None));
        assert!(all.as_str().unwrap().contains("`main`"), "{all}");
        assert_eq!(shown(at(Some(3))), Value::Null);
        let mir = view_mir(cx, analyzed, at(Some(1))).unwrap().value;
        assert!(mir.as_str().unwrap().starts_with("fn app::pair("), "{mir}");
        assert!(matches!(
            view_mir(cx, analyzed, json!({ "position": null })),
            Err(RequestError::InvalidParams(_))
        ));
    });
    with_cx("memory_view_none", false, |cx, analyzed, uri| {
        let params = json!({ "textDocument": { "uri": uri } });
        assert_eq!(
            view_ownership(cx, analyzed, params).unwrap().value,
            Value::Null
        );
    });
}

/// A client that opens no document, or a text that cannot be written, gets
/// the text's start as a message, and a package with no facts a message
/// that says when they are read.
#[test]
fn a_command_shows_its_text_as_a_message() {
    with_cx("memory_show", true, |cx, analyzed, uri| {
        let pair = message(cx, analyzed, SHOW_COMMAND, &[json!(uri), json!("pair")]);
        assert!(pair.starts_with("# Memory facts of `app`\n"), "{pair}");
        assert!(!pair.contains("`main`"), "{pair}");
        assert!(
            pair.chars().count() <= MESSAGE_CHARS.saturating_add(3),
            "{pair}"
        );
        let all = message(cx, analyzed, REPORT_COMMAND, &[]);
        assert!(all.contains("`main`"), "{all}");
        assert_eq!(message(cx, analyzed, REPORT_COMMAND, &[json!(uri)]), all);
        let none = message(cx, analyzed, SHOW_COMMAND, &[json!(uri), json!("gone")]);
        assert!(
            none.starts_with("cheby: there are no memory facts"),
            "{none}"
        );
    });
    with_cx("memory_show_none", false, |cx, analyzed, _| {
        let none = message(cx, analyzed, REPORT_COMMAND, &[]);
        assert!(
            none.starts_with("cheby: there are no memory facts"),
            "{none}"
        );
    });
}

/// `cheby.refreshOwnership` asks the main loop for a run, of one package
/// or of all, and an argument that is no file is refused.
#[test]
fn refresh_is_an_effect() {
    with_cx("memory_refresh", false, |cx, analyzed, uri| {
        let refresh =
            |arguments: &[Value]| execute(cx, &[analyzed], REFRESH_COMMAND, arguments).unwrap();
        for (arguments, named) in [(vec![], false), (vec![json!(uri)], true)] {
            let effects = refresh(&arguments).unwrap().effects;
            assert!(
                matches!(effects.as_slice(), [Effect::RefreshOwnership { path }]
                    if path.is_some() == named),
                "{effects:?}"
            );
        }
        assert!(refresh(&[json!(3)]).is_err());
        assert!(
            execute(cx, &[analyzed], SHOW_COMMAND, &[])
                .unwrap()
                .is_err()
        );
        assert!(execute(cx, &[analyzed], "cheby.explain", &[]).is_none());
    });
}
