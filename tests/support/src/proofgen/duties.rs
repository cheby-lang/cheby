//! Interfaces whose functions require something, met by functions that call
//! themselves with arguments that the interface may not allow (D-3090).

use super::{INTS, Module};

/// How deep the value that a function recurses over is.
const DEPTHS: &[&str] = &["0", "1", "2"];

pub(super) fn duties(m: &mut Module) {
    m.item(
        "type Chain {\n  End,\n  Link(Chain),\n}\n\n\
         fn chain(n: Int) -> Chain {\n  case n <= 0 {\n    \
         True => End\n    False => Link(chain(n - 1))\n  }\n}",
    );
    for name in ["duty", "task"] {
        duty(m, name);
    }
}

/// An interface with the function `name`, the function of `Chain` that meets it
/// or not, and a caller through a bound that relies on it.
fn duty(m: &mut Module, name: &str) {
    let mut iface = name.to_owned();
    if let Some(first) = iface.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    // What the interface asks of the number, and what it promises of the
    // result: often the same, which the end of the recursion then keeps.
    let asked = m.atom("n");
    let promised = if m.source.chance(65) {
        asked.replace('n', "r")
    } else {
        m.atom("r")
    };
    let refined = m.source.chance(30);
    if refined {
        let alias = asked.replace('n', "v");
        m.item(&format!("type {iface}Of = Int where v => {alias}"));
    }
    let (param, asks) = if refined {
        (format!("{iface}Of"), String::new())
    } else {
        ("Int".to_owned(), format!("\n    requires {asked}"))
    };
    m.item(&format!(
        "interface {iface} {{\n  fn {name}(x: Self, n: {param}) -> Int{asks}\n    \
         ensures r => {promised}\n}}"
    ));
    let end = if m.source.chance(65) {
        "n".to_owned()
    } else {
        m.base("n")
    };
    let step = m.step("n");
    m.item(&format!(
        "fn {name}(x: Chain, n: Int) -> Int {{\n  case x {{\n    End => {end}\n    \
         Link(rest) => {{\n      let k = {name}(rest, {step})\n      k\n    }}\n  }}\n}}"
    ));
    m.item(&format!(
        "fn uses_{name}<A: {iface}>(x: A, n: {param}) -> Int{}\n  ensures r => {promised}\n{{\n  \
         let r = {iface}::{name}(x, n)\n  r\n}}",
        asks.replace("\n    ", "\n  ")
    ));
    let caller = format!("run_{name}");
    let text = format!("fn {caller}(d: Int, n: Int) -> Int {{\n  uses_{name}(chain(d), n)\n}}");
    m.function(&caller, &text, &[DEPTHS, INTS]);
}
