//! Which document a buffer belongs to.

use std::path::{Component, Path, PathBuf};

/// The root document `text` (the contents of `path`) names in a `% !TEX root = …`
/// line, or `path` itself when it is a complete document.
pub fn root_of(path: &Path, text: &str) -> Option<PathBuf> {
    if let Some(target) = magic_root(text) {
        let dir = path.parent().unwrap_or(Path::new(""));
        let mut target = normalise(&dir.join(target));
        if target.extension().is_none() {
            target.set_extension("tex");
        }
        return Some(target);
    }
    is_complete_document(text).then(|| path.to_path_buf())
}

fn magic_root(text: &str) -> Option<&str> {
    text.lines().take(20).find_map(|line| {
        let rest = line.trim_start().strip_prefix('%')?.trim_start();
        let rest = rest.strip_prefix('!')?.trim_start();
        let rest = rest
            .strip_prefix("TEX")
            .or_else(|| rest.strip_prefix("TeX"))?
            .trim_start();
        let rest = rest.strip_prefix("root")?.trim_start();
        let value = rest.strip_prefix('=')?.trim();
        (!value.is_empty()).then_some(value)
    })
}

fn is_complete_document(text: &str) -> bool {
    text.lines().any(|line| {
        let code = line.split('%').next().unwrap_or("");
        code.contains("\\documentclass")
            || code.contains("\\documentstyle")
            || code.contains("\\bye")
    })
}

/// Resolves `.` and `..` lexically, and symbolic links in the longest prefix that
/// exists, so the same file reached two ways yields one path.
pub fn normalise(path: &Path) -> PathBuf {
    let mut lexical = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other),
        }
    }
    let mut existing = lexical.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            return missing
                .iter()
                .rev()
                .fold(canonical, |path, name| path.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                existing = parent;
            }
            _ => return lexical,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_magic_root_relative_to_the_buffer() {
        let text = "% !TEX root = ../main\n\\section{Intro}\n";
        let root = root_of(Path::new("/nowhere/doc/chapters/intro.tex"), text);
        assert_eq!(root, Some(PathBuf::from("/nowhere/doc/main.tex")));
    }

    #[test]
    fn complete_documents_are_their_own_root() {
        let path = Path::new("/nowhere/main.tex");
        assert_eq!(
            root_of(path, "\\documentclass{article}\n"),
            Some(path.to_path_buf())
        );
        assert_eq!(root_of(path, "text\n\\bye\n"), Some(path.to_path_buf()));
        assert_eq!(root_of(path, "% \\documentclass{article}\n"), None);
        assert_eq!(root_of(path, "\\section{A chapter}\n"), None);
    }
}
