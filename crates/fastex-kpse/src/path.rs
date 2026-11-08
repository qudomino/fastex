pub(crate) fn concat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// Absolute, or explicitly relative (`./`, `../`) when `relative_ok`.
pub(crate) fn absolute_p(name: &[u8], relative_ok: bool) -> bool {
    name.first() == Some(&b'/')
        || (relative_ok && (name.starts_with(b"./") || name.starts_with(b"../")))
}

/// Collapses a run of leading slashes to one, as kpathsea does before every lookup.
pub(crate) fn normalize(path: &[u8]) -> &[u8] {
    let slashes = path.iter().take_while(|&&b| b == b'/').count();
    if slashes > 1 {
        &path[slashes - 1..]
    } else {
        path
    }
}

pub(crate) fn dirname(name: &[u8]) -> &[u8] {
    let mut loc = name.len();
    while loc > 0 && name[loc - 1] != b'/' {
        loc -= 1;
    }
    if loc == 0 {
        return b".";
    }
    while loc > 1 && name[loc - 1] == b'/' {
        loc -= 1;
    }
    &name[..loc]
}

pub(crate) fn basename(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b'/') {
        Some(slash) => &name[slash + 1..],
        None => name,
    }
}

/// The text after the last `.` of the last path component, if there is one.
pub(crate) fn find_suffix(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    if name[dot..].contains('/') {
        None
    } else {
        Some(&name[dot + 1..])
    }
}

pub(crate) fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirname_matches_xdirname() {
        assert_eq!(dirname(b"./foo.tex"), b".");
        assert_eq!(dirname(b"/a/b/c"), b"/a/b");
        assert_eq!(dirname(b"/a//c"), b"/a");
        assert_eq!(dirname(b"/c"), b"/");
        assert_eq!(dirname(b"c"), b".");
    }

    #[test]
    fn suffixes() {
        assert_eq!(find_suffix("a.b/c"), None);
        assert_eq!(find_suffix("a/c.tfm"), Some("tfm"));
        assert_eq!(normalize(b"///a"), b"/a");
    }
}
