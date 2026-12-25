//! Function values that check their arguments, through the handles of std and
//! through records and closures that hold one (D-3093). A handle has no wrapper,
//! so what a function takes shows only in the report: `cheby verify` names each
//! function of this family that may break the type of a value it gets there.

use super::{INTS, Module};

pub(super) fn handles(m: &mut Module) {
    let alias = m.atom("v");
    m.item(&format!(
        "type Kept = Int where v => {alias}\n\n\
         type Post<T> {{\n  tx: channel::Sender<T>,\n  rx: channel::Receiver<T>,\n}}\n\n\
         priv fn post<T>() -> Post<T> {{\n  \
         let (tx, rx) = channel::new::<T>(1)\n  Post {{ tx: tx, rx: rx }}\n}}\n\n\
         priv fn put<T>(p: Post<T>, x: T) -> Nil {{\n  \
         let _ = channel::send(p.tx, x)\n  Nil\n}}"
    ));
    let ways = [
        (
            "sends",
            "  let (tx, rx) = channel::new::<fn(Int) -> Int>(1)\n  \
             let _ = channel::send(tx, f)\n  case channel::receive(rx) {\n    \
             Ok(g) => g(x)\n    Err(_) => 0\n  }",
        ),
        (
            "posts",
            "  let p: Post<fn(Int) -> Int> = post()\n  put(p, f)\n  \
             case channel::receive(p.rx) {\n    Ok(g) => g(x)\n    Err(_) => 0\n  }",
        ),
        (
            "lists",
            "  let (tx, rx) = channel::new::<List<fn(Int) -> Int>>(1)\n  \
             let _ = channel::send(tx, [f])\n  case channel::receive(rx) {\n    \
             Ok([g, ..]) => g(x)\n    Ok([]) | Err(_) => 0\n  }",
        ),
    ];
    for (name, body) in ways {
        let taken = m.pick(&["Int", "Kept", "Kept"]);
        let more = m.small();
        let text = format!(
            "fn {name}(x: Int) -> Int {{\n  \
             let f: fn({taken}) -> Int = fn(v) {{ v + {more} }}\n{body}\n}}"
        );
        m.function(name, &text, &[INTS]);
    }
}
