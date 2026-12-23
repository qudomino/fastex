//! Which document a buffer belongs to.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Gives the latest text of a file, from an editor's buffer or the disk, or `None` when
/// there is no such file.
pub type ReadSource<'a> = dyn Fn(&Path) -> Option<Arc<str>> + 'a;

/// Reads `path` from the disk, with bytes that are not UTF-8 replaced.
pub fn read_from_disk(path: &Path) -> Option<Arc<str>> {
    std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into())
}

/// The root document that `path`, whose contents are `text`, selects when the preview
/// shows `current`: the one a `% !TEX root = …` line names, or `path` itself when it is
/// a complete document. A file that `current` reads with `\input` and that makes
/// `current` complete, as a preamble with `\documentclass` does, is part of `current`.
pub fn root_of(path: &Path, text: &str, current: Option<&Path>, read: &ReadSource) -> Option<PathBuf> {
    if let Some(target) = magic_root(text) {
        let dir = path.parent().unwrap_or(Path::new(""));
        let mut target = normalise(&dir.join(target));
        if target.extension().is_none() {
            target.set_extension("tex");
        }
        return Some(target);
    }
    let completed_by = Sources::of(path, read).file_with(path, text, &completes_document)?;
    if let Some(current) = current.filter(|c| *c != path)
        && let Some(current_text) = read(current)
    {
        let completes_current =
            Sources::of(current, read).file_with(current, &current_text, &completes_document).as_deref() == Some(path);
        let is_part = completes_current
            || completed_by != path && Sources::of(current, read).all_read_by(current, &current_text).contains(path);
        if is_part {
            return None;
        }
    }
    Some(path.to_path_buf())
}

fn magic_root(text: &str) -> Option<&str> {
    text.lines().take(20).find_map(|line| {
        let rest = line.trim_start().strip_prefix('%')?.trim_start();
        let rest = rest.strip_prefix('!')?.trim_start();
        let rest = rest.strip_prefix("TEX").or_else(|| rest.strip_prefix("TeX"))?.trim_start();
        let rest = rest.strip_prefix("root")?.trim_start();
        let value = rest.strip_prefix('=')?.trim();
        (!value.is_empty()).then_some(value)
    })
}

fn completes_document(code: &str) -> bool {
    has_document_class(code) || code.contains("\\bye")
}

fn has_document_class(code: &str) -> bool {
    code.contains("\\documentclass") || code.contains("\\documentstyle")
}

/// Whether the document `path`, whose contents are `text`, uses `\documentclass` or
/// `\documentstyle` outside a comment, in itself or in a file it reads with `\input`.
pub fn declares_document_class(path: &Path, text: &str, read: &ReadSource) -> bool {
    Sources::of(path, read).file_with(path, text, &has_document_class).is_some()
}

/// The files a document reads with `\input` by a literal name, found relative to the
/// document's directory. Files that only a TeX search path leads to are left out.
struct Sources<'a> {
    dir: &'a Path,
    read: &'a ReadSource<'a>,
    seen: HashSet<PathBuf>,
}

impl<'a> Sources<'a> {
    fn of(document: &'a Path, read: &'a ReadSource<'a>) -> Sources<'a> {
        Sources { dir: document.parent().unwrap_or(Path::new("")), read, seen: HashSet::new() }
    }

    /// The first file with a line of code that satisfies `test`, in the order TeX reads
    /// the files, starting with `path`.
    fn file_with(&mut self, path: &Path, text: &str, test: &dyn Fn(&str) -> bool) -> Option<PathBuf> {
        self.seen.insert(path.to_path_buf());
        for code in code_lines(text) {
            if test(code) {
                return Some(path.to_path_buf());
            }
            for name in inputs_in(code) {
                let Some((input, text)) = self.find(name) else { continue };
                if self.seen.contains(&input) {
                    continue;
                }
                if let Some(found) = self.file_with(&input, &text, test) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn all_read_by(mut self, path: &Path, text: &str) -> HashSet<PathBuf> {
        self.file_with(path, text, &|_| false);
        self.seen
    }

    fn find(&self, name: &str) -> Option<(PathBuf, Arc<str>)> {
        let with_extension = (!name.ends_with(".tex")).then(|| format!("{name}.tex"));
        with_extension.iter().map(String::as_str).chain([name]).find_map(|name| {
            let path = normalise(&self.dir.join(name));
            Some((path.clone(), (self.read)(&path)?))
        })
    }
}

/// The literal file names that `\input` takes in a line of code, as `\input{name}`,
/// `\input "name"` or `\input name`.
fn inputs_in(code: &str) -> impl Iterator<Item = &str> {
    code.split("\\input").skip(1).filter_map(|rest| {
        if rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '@') {
            return None;
        }
        let rest = rest.trim_start();
        let name = if let Some(braced) = rest.strip_prefix('{') {
            braced.split_once('}')?.0.trim().trim_matches('"')
        } else if let Some(quoted) = rest.strip_prefix('"') {
            quoted.split_once('"')?.0
        } else {
            rest.split(|c: char| c.is_whitespace() || matches!(c, '\\' | '{' | '}')).next()?
        };
        (!name.is_empty() && !name.contains(['\\', '#'])).then_some(name)
    })
}

/// Each line of `text` up to its first `%` that no backslash escapes, under the
/// catcodes of plain TeX and LaTeX.
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(|line| {
        let bytes = line.as_bytes();
        let mut escaped = false;
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'%' if !escaped => return &line[..i],
                b'\\' => escaped = !escaped,
                _ => escaped = false,
            }
        }
        line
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
            return missing.iter().rev().fold(canonical, |path, name| path.join(name));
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

    fn nothing(_: &Path) -> Option<Arc<str>> {
        None
    }

    /// Reads from `files`, named relative to `/nowhere`.
    fn from<'a>(files: &'a [(&'a str, &'a str)]) -> impl Fn(&Path) -> Option<Arc<str>> + 'a {
        move |path| {
            let (_, text) = files.iter().find(|(name, _)| Path::new("/nowhere").join(name) == path)?;
            Some((*text).into())
        }
    }

    fn root(files: &[(&str, &str)], opened: &str, current: Option<&str>) -> Option<PathBuf> {
        let read = from(files);
        let path = Path::new("/nowhere").join(opened);
        let current = current.map(|c| Path::new("/nowhere").join(c));
        root_of(&path, &read(&path).unwrap(), current.as_deref(), &read)
    }

    const SPLIT: &[(&str, &str)] = &[
        ("main.tex", "\\input{preamble.tex}\n\\begin{document}\n\\input chapter\n\\end{document}\n"),
        ("preamble.tex", "\\input{sub/class}\n"),
        ("sub/class.tex", "\\documentclass{article}\n"),
        ("chapter.tex", "\\section{One}\n\\input{figure}\n"),
        ("figure.tex", "\\documentclass{standalone}\n"),
    ];

    #[test]
    fn finds_magic_root_relative_to_the_buffer() {
        let text = "% !TEX root = ../main\n\\section{Intro}\n";
        let root = root_of(Path::new("/nowhere/doc/chapters/intro.tex"), text, None, &nothing);
        assert_eq!(root, Some(PathBuf::from("/nowhere/doc/main.tex")));
    }

    #[test]
    fn complete_documents_are_their_own_root() {
        let path = Path::new("/nowhere/main.tex");
        let root = |text| root_of(path, text, None, &nothing);
        assert_eq!(root("\\documentclass{article}\n"), Some(path.to_path_buf()));
        assert_eq!(root("text\n\\bye\n"), Some(path.to_path_buf()));
        assert_eq!(root("% \\documentclass{article}\n"), None);
        assert_eq!(root("\\section{A chapter}\n"), None);
    }

    #[test]
    fn a_document_is_complete_through_the_files_it_inputs() {
        assert_eq!(root(SPLIT, "main.tex", None), Some("/nowhere/main.tex".into()));
        assert_eq!(root(SPLIT, "main.tex", Some("sub/class.tex")), Some("/nowhere/main.tex".into()));
    }

    #[test]
    fn the_parts_of_the_current_document_do_not_replace_it() {
        for part in ["preamble.tex", "sub/class.tex", "chapter.tex"] {
            assert_eq!(root(SPLIT, part, Some("main.tex")), None, "{part}");
        }
    }

    #[test]
    fn a_complete_document_that_the_current_one_does_not_need_replaces_it() {
        assert_eq!(root(SPLIT, "figure.tex", Some("main.tex")), Some("/nowhere/figure.tex".into()));
    }

    #[test]
    fn a_document_class_counts_in_every_file_read_by_a_literal_input() {
        let declares = |text| {
            let read = from(SPLIT);
            declares_document_class(Path::new("/nowhere/other.tex"), text, &read)
        };
        assert!(declares("\\input{preamble}\n"));
        assert!(declares("\\input preamble.tex \\relax\n"));
        assert!(declares("\\input \"preamble\"\n"));
        assert!(!declares("% \\input{preamble}\n"));
        assert!(!declares("\\inputlineno preamble\n"));
        assert!(!declares("\\input\\preamble\n\\input story\n\\bye\n"));
    }

    #[test]
    fn files_that_input_each_other_are_read_once() {
        let files = [("a.tex", "\\input b\n"), ("b.tex", "\\input a\n\\input b\n")];
        assert_eq!(root(&files, "a.tex", None), None);
    }

    #[test]
    fn an_escaped_percent_sign_does_not_start_a_comment() {
        let declares = |text| declares_document_class(Path::new("/nowhere/main.tex"), text, &nothing);
        assert!(declares("50\\% off \\documentclass{article}\n"));
        assert!(!declares("50\\\\% \\documentclass{article}\n"));
    }
}
