//! The check that nothing in a release for Windows holds a path of the machine
//! that built it (D-2118, D-3241).

/// The paths that start with one of `roots` in `bytes`, each once: in either
/// direction of the slashes, in any case of letters, and in UTF-8 as in
/// UTF-16. At most ten.
pub(super) fn find(bytes: &[u8], roots: &[String]) -> Vec<String> {
    let folded: Vec<u8> = bytes.iter().copied().map(fold).collect();
    let needles: Vec<(Vec<u8>, usize)> = roots
        .iter()
        // A root such as `/` would match everything.
        .filter(|root| root.len() > 3)
        .flat_map(|root| {
            let narrow: Vec<u8> = root.bytes().map(fold).collect();
            let wide = narrow.iter().flat_map(|byte| [*byte, 0]).collect();
            [(narrow, 1), (wide, 2)]
        })
        .collect();
    let mut found = std::collections::BTreeSet::new();
    for at in 0..folded.len() {
        let rest = folded.get(at..).unwrap_or_default();
        for (needle, step) in &needles {
            if rest.first() == needle.first() && rest.starts_with(needle) {
                let text = bytes.get(at..).unwrap_or_default();
                found.insert(
                    text.iter()
                        .step_by(*step)
                        .take(200)
                        .take_while(|byte| (b' '..=b'~').contains(*byte))
                        .map(|byte| char::from(*byte))
                        .collect::<String>(),
                );
                if found.len() == 10 {
                    return found.into_iter().collect();
                }
            }
        }
    }
    found.into_iter().collect()
}

/// `byte` with one direction of slash and one case of letters.
const fn fold(byte: u8) -> u8 {
    match byte {
        b'/' => b'\\',
        other => other.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::find;

    // @decisions: D-3241
    #[test]
    fn paths_of_the_build_machine() {
        let roots = [r"D:\a\cheby\cheby".to_owned(), r"C:\Users\me".to_owned()];
        let wide: Vec<u8> = r"C:\Users\me\x.obj"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut bytes = b"..d:/a/Cheby/cheby/target/one.o\0/cheby\\crates\0".to_vec();
        bytes.extend(&wide);
        bytes.extend(b"\0\0D:\\a\\other");
        assert_eq!(
            find(&bytes, &roots),
            [r"C:\Users\me\x.obj", "d:/a/Cheby/cheby/target/one.o"]
        );
        assert_eq!(
            find(b"/cheby/crates /rustc/abc", &roots),
            Vec::<String>::new()
        );
    }
}
