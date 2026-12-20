//! What more than one of the broker's test binaries uses.

/// `s` with each of `vars`' words (CUR, LOG, …) replaced by its value, in one pass: a value is never read again, so a
/// temporary folder whose random name holds a word (`/build/.tmp2DIRYn`, KNOWN-GAPS 6zzzh) stays as it is.
pub fn fill_once(s: &str, vars: &[(&str, &str)]) -> String {
    assert!(vars.iter().all(|(k, _)| !k.is_empty()), "an empty word would match everywhere");
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    'scan: while let Some(c) = rest.chars().next() {
        for (k, v) in vars {
            if let Some(after) = rest.strip_prefix(k) {
                out.push_str(v);
                rest = after;
                continue 'scan;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}
